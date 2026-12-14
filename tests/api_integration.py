#!/usr/bin/env python3
"""Real localhost API / detached-process integration; Python standard library only.

Usage: python tests/api_integration.py --exe target/release/gpu-burn-rs.exe
Every server is launched with --simulate and a fresh temporary data directory.
The tests do not access GPU hardware, existing session records, or system settings.
"""
import argparse
import csv
import http.client
import io
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import time
import unittest
import urllib.parse

EXE = None
ACTIVE = {"starting", "running", "stopping"}


def wait_until(fn, timeout=12):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = fn()
        if last:
            return last
        time.sleep(0.06)
    raise AssertionError(f"Condition not reached in {timeout}s; last result={last!r}")


def kill_pid(pid):
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        kernel.OpenProcess.restype = wintypes.HANDLE
        kernel.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
        kernel.TerminateProcess.restype = wintypes.BOOL
        kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        handle = kernel.OpenProcess(0x0001, False, pid)
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            if not kernel.TerminateProcess(handle, 99):
                raise ctypes.WinError(ctypes.get_last_error())
        finally:
            kernel.CloseHandle(handle)
    else:
        import signal
        os.kill(pid, signal.SIGKILL)


class LocalApi:
    def __init__(self):
        self.temp = tempfile.TemporaryDirectory(prefix="sessions-api-test-")
        self.root = Path(self.temp.name)
        self.data = self.root / "data"
        self.server = None
        self.log_handle = None
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            self.port = sock.getsockname()[1]
        self.host = f"127.0.0.1:{self.port}"
        self.url = "http://" + self.host
        self.token = ""
        try:
            self.start_server()
        except BaseException:
            self.shutdown()
            raise

    def start_server(self):
        self.log_handle = (self.root / "server.log").open("ab", buffering=0)
        self.server = subprocess.Popen(
            [str(EXE), "dashboard", "--simulate", "--data-dir", str(self.data),
             "--port", str(self.port), "--no-open", "--stop-grace", "1"],
            stdin=subprocess.DEVNULL, stdout=self.log_handle, stderr=self.log_handle,
        )

        def ready():
            if self.server.poll() is not None:
                raise AssertionError((self.root / "server.log").read_text(errors="replace"))
            try:
                code, _, state = self.request("GET", "/api/status")
                if code == 200 and state["available"]:
                    return state
            except (OSError, http.client.HTTPException):
                return None
            return None

        self.token = wait_until(ready, timeout=12)["token"]

    def stop_server(self):
        if self.server is not None:
            if self.server.poll() is None:
                self.server.kill()
            self.server.wait(timeout=8)
            self.server = None
        if self.log_handle:
            self.log_handle.close()
            self.log_handle = None

    def request(self, method, path, payload=None, headers=None, authenticated=True, raw=None):
        values = dict(headers or {})
        if method == "POST" and authenticated:
            values.setdefault("X-Session-Token", self.token)
        if raw is not None:
            body = raw
            values.setdefault("Content-Type", "application/json")
        elif payload is not None:
            body = json.dumps(payload).encode()
            values.setdefault("Content-Type", "application/json")
        else:
            body = None
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=8)
        try:
            connection.request(method, path, body=body, headers=values)
            response = connection.getresponse()
            content = response.read()
            meta = dict(response.getheaders())
            ctype = response.getheader("Content-Type", "")
            if "application/json" in ctype:
                content = json.loads(content)
            return response.status, meta, content
        finally:
            connection.close()

    def state(self):
        code, _, data = self.request("GET", "/api/status")
        if code != 200:
            raise AssertionError(f"Status failed: {code}, {data!r}")
        return data

    def start(self, seconds, mode="friendly"):
        code, _, data = self.request("POST", "/api/start", {"seconds": seconds, "mode": mode})
        if code != 200:
            raise AssertionError(f"Start failed: {code}, {data!r}")
        return (data["session"] or data["last"])["id"]

    def stopped(self, session_id):
        def ended():
            state = self.state()
            return state if not state["session"] and state["last"] and state["last"]["id"] == session_id else None
        return wait_until(ended)

    def shutdown(self):
        # The service may deliberately have been killed by a test. Stop via CLI
        # in either case, then terminate only the isolated supervisor if necessary.
        try:
            try:
                subprocess.run([str(EXE), "stop", "--data-dir", str(self.data)],
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, timeout=6, check=False)
            except (OSError, subprocess.TimeoutExpired):
                pass
            deadline = time.monotonic() + 4
            active = None
            while time.monotonic() < deadline:
                try:
                    with sqlite3.connect(self.data / "sessions.sqlite3", timeout=1) as db:
                        active = db.execute("SELECT worker_pid FROM sessions WHERE status IN ('starting','running','stopping')").fetchone()
                except sqlite3.Error:
                    active = None
                if not active:
                    break
                time.sleep(0.06)
            if active and active[0]:
                try:
                    kill_pid(active[0])
                except OSError:
                    pass
        finally:
            self.stop_server()
            # Windows may briefly hold file handles while Job Object children exit.
            for _ in range(30):
                try:
                    self.temp.cleanup()
                    break
                except (PermissionError, OSError):
                    time.sleep(0.1)


class ApiIntegration(unittest.TestCase):
    def setUp(self):
        self.api = LocalApi()

    def tearDown(self):
        self.api.shutdown()

    def test_auth_host_origin_validation_and_embedded_assets(self):
        api = self.api
        code, headers, html = api.request("GET", "/")
        self.assertEqual(code, 200)
        self.assertIn(b"Sessions", html)
        csp = next(v for k, v in headers.items() if k.lower() == "content-security-policy")
        self.assertIn("script-src 'self'", csp)
        self.assertNotIn("unsafe-inline", csp)
        self.assertNotIn("unsafe-eval", csp)
        for path in ("/app.js", "/style.css"):
            code, _, data = api.request("GET", path)
            self.assertEqual(code, 200)
            self.assertGreater(len(data), 100)
        self.assertEqual(api.request("GET", "/unknown")[0], 404)
        self.assertEqual(api.request("GET", "/api/status", headers={"Host": "untrusted.example"})[0], 403)
        self.assertEqual(api.request("POST", "/api/start", {"seconds": 1}, authenticated=False)[0], 403)
        self.assertEqual(api.request("POST", "/api/start", {"seconds": 1}, headers={"X-Session-Token": "incorrect"})[0], 403)
        for origin in ("https://untrusted.example", "null", "http://localhost:1"):
            self.assertEqual(api.request("POST", "/api/start", {"seconds": 1}, headers={"Origin": origin})[0], 403)
        for payload in ({"seconds": 0}, {"seconds": 2592001}, {"seconds": -1}, {"seconds": True},
                        {"seconds": 1.5}, {"seconds": "1"}, {"seconds": 1, "mode": "invalid"},
                        {"seconds": 1, "shell": "not permitted"}):
            self.assertIn(api.request("POST", "/api/start", payload)[0], (400, 422))
        self.assertIn(api.request("POST", "/api/start", raw=b"not json")[0], (400, 422))
        self.assertEqual(api.request("POST", "/api/start", raw=b'{"seconds":1,"padding":"' + b'x' * 5000 + b'"}')[0], 413)
        for query in ("?since=bad", "?since=", "?since=2026-08-12T00%3A00%3A00", "?unexpected=value"):
            self.assertEqual(api.request("GET", "/api/status" + query)[0], 400)
        self.assertEqual(api.state()["count"], 0, "Rejected requests must not create session records")
        # Correct same-origin request is accepted, using the real token.
        code, _, data = api.request("POST", "/api/start", {"seconds": 1}, headers={"Origin": api.url})
        self.assertEqual(code, 200)
        session_id = (data["session"] or data["last"])["id"]
        self.assertEqual(api.stopped(session_id)["last"]["status"], "completed")

    def test_server_restart_preserves_running_worker_totals_and_stale_stop_guard(self):
        api = self.api
        initial = api.start(1)
        completed = api.stopped(initial)
        self.assertEqual(completed["last"]["status"], "completed")
        first_elapsed = completed["last"]["elapsed"]
        time.sleep(0.1)  # Let final export release the supervisor lock.
        current = api.start(60)
        running = wait_until(lambda: (s := api.state())["session"] and s["session"]["elapsed"] >= 1 and s)
        before = running["session"]["elapsed"]
        self.assertEqual(api.request("POST", "/api/start", {"seconds": 2})[0], 409)
        self.assertEqual(api.request("POST", "/api/stop", {"id": initial})[0], 409)
        old_token = api.token
        api.stop_server()
        time.sleep(1.2)
        api.start_server()
        self.assertNotEqual(api.token, old_token)
        resumed = api.state()
        self.assertEqual(resumed["session"]["id"], current)
        self.assertGreater(resumed["session"]["elapsed"], before)
        self.assertEqual(api.request("POST", "/api/stop", {"id": current}, headers={"X-Session-Token": old_token})[0], 403)
        self.assertEqual(api.request("POST", "/api/stop", {"id": current})[0], 200)
        result = api.stopped(current)
        self.assertEqual(result["last"]["status"], "interrupted")
        self.assertAlmostEqual(result["total"], first_elapsed + result["last"]["elapsed"], places=6)
        self.assertEqual(result["count"], 2)
        code, _, total = api.request("GET", "/total.txt")
        self.assertEqual(code, 200)
        self.assertIn(b"Total hours:", total)
        self.assertNotIn(b"Total seconds", total)
        code, _, history = api.request("GET", "/history.csv")
        self.assertEqual(code, 200)
        rows = list(csv.DictReader(io.StringIO(history.decode())))
        self.assertEqual(len(rows), 2)
        self.assertEqual([row["status"] for row in rows], ["completed", "interrupted"])
        self.assertTrue(all(row["mode"] == "simulation" for row in rows))
        query = "?" + urllib.parse.urlencode({"since": "2099-01-01T00:00:00Z"})
        _, _, future = api.request("GET", "/api/status" + query)
        self.assertEqual(future["scope_total"], 0)
        self.assertEqual(future["scope_count"], 0)
        self.assertEqual(future["total"], result["total"])
        self.assertIn(b"Total hours: 0.0000", api.request("GET", "/total.txt" + query)[2])

    def test_supervisor_crash_recovers_without_inventing_downtime(self):
        api = self.api
        current = api.start(60)
        running = wait_until(lambda: (s := api.state())["session"] and s["session"]["elapsed"] >= 1 and s)
        checkpoint = running["session"]["elapsed"]
        kill_pid(running["session"]["worker_pid"])
        recovered = api.stopped(current)
        self.assertEqual(recovered["last"]["status"], "interrupted")
        self.assertGreaterEqual(recovered["total"], checkpoint)
        self.assertLess(recovered["total"] - checkpoint, 1.5)
        time.sleep(0.25)
        self.assertEqual(api.state()["total"], recovered["total"])
        # New work can start only after both supervisor and worker locks release.
        next_session = api.start(1)
        self.assertEqual(api.stopped(next_session)["last"]["status"], "completed")


def main():
    global EXE
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", required=True, type=Path)
    args, remainder = parser.parse_known_args()
    EXE = args.exe.resolve(strict=True)
    unittest.main(argv=[__file__, *remainder], verbosity=2)


if __name__ == "__main__":
    main()
