// Runs the actual Rust server with isolated simulation records, never a GPU.
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
const directory = await mkdtemp(join(tmpdir(), 'sessions-browser-test-'));
const binary = resolve(process.env.SESSIONS_TEST_BINARY || `target/debug/gpu-burn-rs${process.platform === 'win32' ? '.exe' : ''}`);
const child = spawn(binary, ['dashboard','--simulate','--data-dir',directory,'--port','8788','--no-open'], {stdio:'inherit'});
child.on('error',error=>{console.error(error);process.exitCode=1;});
child.on('exit',async code=>{await rm(directory,{recursive:true,force:true});process.exit(code || 0);});
for(const sig of ['SIGINT','SIGTERM']) process.on(sig,()=>child.kill(sig));
