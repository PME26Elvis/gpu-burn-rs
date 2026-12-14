#!/usr/bin/env python3
"""Build deterministic-layout Windows archives; never copies personal records."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]

def package_licenses(stage):
    metadata=json.loads(subprocess.check_output(['cargo','metadata','--locked','--format-version','1'],cwd=ROOT,text=True))
    output=stage/'THIRD_PARTY_LICENSES'; output.mkdir()
    entries=[]
    for package in metadata['packages']:
        if not package.get('source'): continue
        source=Path(package['manifest_path']).parent
        dest=output/(package['name']+'-'+package['version'])
        selected=[p for p in source.iterdir() if p.is_file() and p.name.lower().startswith(('license','licence','copying','notice','copyright'))]
        if selected:
            dest.mkdir()
            for item in selected: shutil.copy2(item,dest/item.name)
        entries.append({'name':package['name'],'version':package['version'],'license':package['license'],'repository':package['repository']})
    (output/'dependencies.json').write_text(json.dumps(entries,indent=2)+'\n',encoding='utf-8')

def archive(stage,name):
    output=ROOT/'dist'/name
    # Cargo package license files can carry reproducible epoch timestamps.
    # ZIP's DOS timestamp range starts in 1980; clamp metadata, preserve bytes.
    with zipfile.ZipFile(output,'w',zipfile.ZIP_DEFLATED,compresslevel=6,strict_timestamps=False) as zipped:
        for path in sorted(stage.rglob('*')):
            if path.is_file(): zipped.write(path,Path(stage.name)/path.relative_to(stage))
    return output

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary',type=Path,required=True)
    parser.add_argument('--bundle-cuda',action='store_true')
    args=parser.parse_args()
    binary=args.binary.resolve()
    if not binary.is_file(): raise SystemExit('Build the Windows binary first.')
    stage=ROOT/'dist/gpu-burn-rs-windows-x64'
    if stage.exists(): shutil.rmtree(stage)
    stage.mkdir(parents=True)
    shutil.copy2(binary,stage/'gpu-burn-rs.exe')
    for name in ('README.md','LICENSE','THIRD_PARTY_NOTICES.md'):
        shutil.copy2(ROOT/name,stage/name)
    shutil.copytree(ROOT/'docs',stage/'docs')
    (stage/'Sessions.cmd').write_bytes(b'@echo off\r\ncd /d "%~dp0"\r\n"%~dp0gpu-burn-rs.exe" dashboard --open\r\nif errorlevel 1 pause\r\n')
    package_licenses(stage)
    files=[archive(stage,'gpu-burn-rs-windows-x64-minimal.zip')]
    if args.bundle_cuda:
        subprocess.run([sys.executable,str(ROOT/'scripts/fetch_cuda_runtime.py'),'--output',str(stage/'runtime/cuda')],check=True,cwd=ROOT)
        files.append(archive(stage,'gpu-burn-rs-windows-x64.zip'))
    lines=[]
    for path in files:
        with path.open('rb') as stream:
            digest=hashlib.file_digest(stream,'sha256').hexdigest()
        lines.append(digest+'  '+path.name)
        print(path.name,path.stat().st_size,'bytes',digest)
    (ROOT/'dist/SHA256SUMS.txt').write_text('\n'.join(lines)+'\n',encoding='utf-8')

if __name__=='__main__':main()
