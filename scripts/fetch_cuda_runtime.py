#!/usr/bin/env python3
"""Fetch pinned NVIDIA Windows redistributables and copy DLLs + their licenses.

No driver DLL is distributed. This is a packaging helper (Python is not needed
on the end user's PC). Invoke from a GitHub Actions Windows/Linux runner:
    python scripts/fetch_cuda_runtime.py --output dist/runtime/cuda
"""
from __future__ import annotations
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import urllib.request
import zipfile


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def fetch(url: str, target: Path, expected: str) -> None:
    if target.exists() and sha256(target) == expected:
        return
    partial = target.with_suffix(target.suffix + '.partial')
    try:
        print(f'Downloading {target.name}', flush=True)
        request = urllib.request.Request(url, headers={'User-Agent': 'gpu-burn-rs-release/0.1'})
        with urllib.request.urlopen(request, timeout=120) as response, partial.open('wb') as output:
            shutil.copyfileobj(response, output, length=1024 * 1024)
        actual = sha256(partial)
        if actual != expected:
            raise RuntimeError(f'{target.name}: SHA-256 mismatch: {actual}, expected {expected}')
        partial.replace(target)
    finally:
        partial.unlink(missing_ok=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--cache', type=Path, default=Path('.cache/cuda-redist'))
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    args.cache.mkdir(parents=True, exist_ok=True)
    manifest = json.loads(Path(__file__).with_name('cuda-redist-windows.json').read_text())
    files = []
    for name, package in manifest['packages'].items():
        source = package['relative_path']
        archive = args.cache / Path(source).name
        fetch(manifest['base_url'] + source, archive, package['sha256'])
        licenses = []
        dlls = []
        with zipfile.ZipFile(archive) as zipped:
            for item in zipped.infolist():
                path = Path(item.filename)
                if item.is_dir():
                    continue
                basename = path.name
                if basename.lower().endswith('.dll') and 'bin' in path.parts:
                    if basename.lower() == 'nvcuda.dll':
                        raise RuntimeError('Driver DLL must never be redistributed')
                    target = args.output / basename
                    dlls.append(target.name)
                elif 'license' in basename.lower() or 'eula' in basename.lower():
                    target = args.output / 'licenses' / name / basename
                    licenses.append(str(target.relative_to(args.output)))
                else:
                    continue
                target.parent.mkdir(parents=True, exist_ok=True)
                # Only copy validated basenames; never unpack archive paths.
                with zipped.open(item) as src, target.open('wb') as dst:
                    shutil.copyfileobj(src, dst)
                files.append({'path': str(target.relative_to(args.output)),
                              'sha256': sha256(target), 'source_package': name})
        if not dlls or not licenses:
            raise RuntimeError(f'{name}: expected redistributable DLLs and license text, got {dlls}, {licenses}')
        print(f'{name} {package["version"]}: {len(dlls)} DLL(s), {len(licenses)} license file(s)', flush=True)
    expected = ['cublas64_12.dll', 'cublasLt64_12.dll', 'nvrtc64_120_0.dll',
                'nvrtc-builtins64_128.dll', 'cudart64_12.dll']
    missing = [name for name in expected if not (args.output / name).is_file()]
    if missing:
        raise RuntimeError('Required runtime binaries missing: ' + ', '.join(missing))
    result = {**manifest, 'installed_files': files,
              'driver': 'Not bundled; install a compatible NVIDIA driver separately'}
    (args.output / 'manifest.json').write_text(json.dumps(result, indent=2) + '\n')
    print('Pinned CUDA runtime verified and packaged.', flush=True)


if __name__ == '__main__':
    main()
