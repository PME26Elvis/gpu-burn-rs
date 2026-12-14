# Counter and history

SQLite (`sessions.sqlite3`) is the authority. `total.txt` and `history.csv` are regenerated snapshots for reading or downloading. Editing a text export does not edit the counter. Keep the data directory when replacing the executable.

## What the counter measures

The supervisor records an elapsed duration from its monotonic clock after a worker reports ready. The application counts elapsed session time, including deliberate gaps in Desktop Friendly mode and shutdown time; it does not claim this is GPU busy time, electrical energy, or successful matrix operations. Initialization before the first worker is ready contributes zero. Multiple GPUs running in one session count as one period of elapsed wall time, not the sum of their individual durations.

A checkpoint is committed approximately once per second. A normal stop saves the final duration. After an unexpected supervisor exit, recovery keeps its last committed duration and marks it interrupted. The interval between a crash and restarting the application is never added. A power or storage failure can lose time since the last successful commit; Windows/driver freezes can prevent a checkpoint from being made at all.

Completed, interrupted and failed sessions all retain the time they actually recorded. A failed startup can have zero duration. The `mode` column identifies maximum, friendly, simulation or imported legacy sessions; a simulation record must not be interpreted as GPU activity. The controlling application chooses the simulation data directory.

## Date ranges

The dashboard defaults to **All time**. The browser converts the selected local calendar date at midnight to an explicit UTC instant. The server accepts only timezone-aware RFC3339 values; it does not assume the server's timezone matches the browser.

For each record, the recorded interval is its start timestamp plus its saved monotonic elapsed duration. Only overlap with the chosen range is counted. For example, a session from 22:00 to 02:00 contributes two hours to a range beginning at the intervening midnight. The current session contributes its latest committed checkpoint.

A recovered session's `ended_at` is the recovery observation, which can be much later than the real stop. That field is never used to inflate its duration or date-range count. Imported records without a start timestamp fall back to their creation timestamp.

All-time session count includes zero-duration attempts. A filtered count includes only sessions with positive overlap. Wall-clock adjustments do not change the accumulated monotonic duration. Calendar placement is anchored to the original start timestamp, so if the Windows clock was wrong or was adjusted during a run, the calendar attribution is an estimate rather than a reconstructed historical clock timeline. Importing timestamps recorded with whole-second precision does not recover subsecond information.

## Text exports

- `total.txt`: four decimal places in **hours**, session count, scope and update timestamp. The persistent file is always all-time. A scoped HTTP download is calculated separately.
- `history.csv`: full history, including source-compatible seconds and HH:MM:SS columns plus `target_hours`, `elapsed_hours`, and `mode`. These are precise records, whereas the UI rounds total hours to two decimal places.
- `sessions.sqlite3`, and any `-wal`/`-shm` files: SQLite's authoritative state. Do not delete a sidecar while the application runs.

Exports use a flushed temporary file and atomic replacement on Windows and Unix. Both exports come from one database snapshot. A crash between replacements can leave one text file older than the other; the next export regenerates both. If an external program holds an export open without allowing replacement, the application logs a warning and continues the session using the authoritative SQLite history. It retries the text exports at the next checkpoint, session shutdown, or dashboard startup. Close the external reader to allow replacement. Database checkpoint errors still fail the session; only derived text export failures are best effort. Dashboard downloads are generated in memory from SQLite and do not hold the persistent text files open.

## Importing compatible history

The optional `import-history` command accepts a compatible external SQLite session-history database, not arbitrary SQLite files or native `gpu-burn-rs` databases. Close the source application and preserve a backup before importing. Copying only an active WAL database's main file can omit recent records; include its existing WAL or close the source cleanly before copying.

```powershell
.\gpu-burn-rs.exe import-history "C:\path\to\sessions.sqlite3"
.\gpu-burn-rs.exe history
```

The supported source schema contains a `sessions` table with `id`, `created_at`, `started_at`, `ended_at`, `target`, `elapsed`, `status`, `exit_code`, and `detail` columns. Durations are in seconds, and timestamp values must use RFC3339 with an explicit timezone. The importer retains compatible session records without replacing the destination database.

The importer never opens the original file through SQLite. It reads a stable copy of the main file and any WAL twice, rejects changes observed during that copy, and opens only a private temporary snapshot. It does not create or update the source database's SHM or WAL files. A live rollback journal, invalid schema, negative/non-finite duration, invalid timezone/timestamp, or file larger than 256 MiB is rejected. All rows are validated before the destination transaction commits.

Imported IDs are namespaced. The original session ID and creation time define import identity, independent of source filename. Reimporting the same snapshot, including a renamed copy, is a no-op. If a previously imported session changes in the source, import fails transactionally rather than overwriting the earlier record or counting the same run twice. Import a final, stopped source snapshot to avoid that ambiguity.

Records left in starting/running/stopping state by an old crash become interrupted and retain only their recorded elapsed time. The importer does not control any process associated with the source database. It refuses native application databases as import sources, including its own destination. Existing destination records, including an active session, remain intact; imported records do not displace newer records in chronological ordering.

## Invariants for maintainers

- Only one starting/running/stopping record is permitted by a SQLite unique index.
- The session manager also uses an OS lock; a database row alone does not prove whether a supervisor or GPU process is alive.
- `recover_active` may be called only after the caller acquires the relevant process locks and establishes that the prior supervisor is gone.
- Elapsed checkpoints must be finite, nonnegative and monotonically nondecreasing; positive elapsed time requires a recorded start.
- A stop request does not change elapsed time and is scoped to the current session's exact ID. A stale stop cannot stop a later run.
- `mark_running` returns false if a stop arrived during startup. The supervisor must respect that result.
- All mutation methods return errors instead of concealing a failed database commit.
