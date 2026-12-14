//! Cross-platform process isolation. Child processes wait for a pipe handshake
//! before CUDA initialization, so a failed Windows Job assignment never starts work.
use anyhow::{Context, Result};
use fs2::FileExt;
use std::{
    fs::{File, OpenOptions},
    path::Path,
    process::{Child, Command},
};

pub struct FileLock {
    _file: File,
}
impl FileLock {
    pub fn exclusive(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        FileExt::lock_exclusive(&file)?;
        Ok(Self { _file: file })
    }
    pub fn try_exclusive(path: &Path) -> Result<Option<Self>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => Ok(Some(Self { _file: file })),
            // Windows returns ERROR_LOCK_VIOLATION, which does not necessarily
            // map to WouldBlock. fs2 exposes the platform's contention code.
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
    pub fn shared(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        FileExt::lock_shared(&file)?;
        Ok(Self { _file: file })
    }
}

pub fn detach(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe; no allocations or inherited locks.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}

pub fn arm_parent_death(expected_parent: u32) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: constant prctl arguments; verify the race between fork and prctl.
        unsafe {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            if libc::getppid() as u32 != expected_parent {
                anyhow::bail!("Supervisor exited before worker initialization");
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = expected_parent;
    Ok(())
}

pub struct WorkerGroup {
    #[cfg(windows)]
    job: windows_sys::Win32::Foundation::HANDLE,
}
impl WorkerGroup {
    pub fn new() -> Result<Self> {
        #[cfg(windows)]
        {
            use std::mem::{size_of, zeroed};
            use windows_sys::Win32::{Foundation::CloseHandle, System::JobObjects::*};
            // SAFETY: structures have the Windows SDK layout; the owned job handle
            // is closed in Drop. No child inherits this handle.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return Err(std::io::Error::last_os_error().into());
                }
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const _,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) == 0
                {
                    let error = std::io::Error::last_os_error();
                    CloseHandle(job);
                    return Err(error.into());
                }
                Ok(Self { job })
            }
        }
        #[cfg(not(windows))]
        {
            Ok(Self {})
        }
    }
    pub fn attach(&self, child: &mut Child) -> Result<()> {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
            // SAFETY: both handles are live. The child is blocked on its stdin
            // handshake and has not entered any CUDA code yet.
            if unsafe { AssignProcessToJobObject(self.job, child.as_raw_handle()) } == 0 {
                let error = std::io::Error::last_os_error();
                let _ = child.kill();
                let _ = child.wait();
                return Err(error).context("Could not isolate GPU worker in Windows Job Object");
            }
        }
        #[cfg(not(windows))]
        let _ = child;
        Ok(())
    }
}
impl Drop for WorkerGroup {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job);
        }
    }
}

/// Owned child always reaped on normal paths. Termination may itself fail when
/// a kernel driver is wedged; the supervisor must retain its session lock then.
pub struct ManagedChild(pub Child);
impl Drop for ManagedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn browser(url: &str) -> Result<()> {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "start", "", url]);
        detach(&mut cmd);
        cmd.spawn().context("Opening default browser")?;
    }
    #[cfg(not(windows))]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("Open the displayed URL in your browser")?;
    }
    Ok(())
}
