//! Locating external engines and launching them without console windows.
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Directory holding one sub-folder per engine.
pub fn engines_dir() -> PathBuf {
    if let Ok(p) = std::env::var("EC_ENGINES") {
        return PathBuf::from(p);
    }
    let starts = [std::env::current_exe().ok(), std::env::current_dir().ok()];
    for s in starts.into_iter().flatten() {
        for a in s.ancestors() {
            let c = a.join("runtime").join("engines");
            if c.is_dir() {
                return c;
            }
        }
    }
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    Path::new(&base).join("EnhanceCraft").join("engines")
}

/// Find `exe` inside `engines/<engine>/` (release archives nest it at differing depths).
pub fn find_exe(engine: &str, exe: &str) -> Result<PathBuf> {
    fn walk(d: &Path, exe: &str, depth: u8) -> Option<PathBuf> {
        let p = d.join(exe);
        if p.is_file() {
            return Some(p);
        }
        if depth == 0 {
            return None;
        }
        std::fs::read_dir(d).ok()?.flatten().filter(|e| e.path().is_dir()).find_map(|e| walk(&e.path(), exe, depth - 1))
    }
    let root = engines_dir().join(engine);
    match walk(&root, exe, 3) {
        Some(p) => Ok(p),
        None => bail!("{exe} is not installed (looked in {})", root.display()),
    }
}

pub fn ffmpeg() -> Result<PathBuf> {
    find_exe("ffmpeg", "ffmpeg.exe")
}
pub fn ffprobe() -> Result<PathBuf> {
    find_exe("ffmpeg", "ffprobe.exe")
}

pub fn command(p: &Path) -> Command {
    let mut c = Command::new(p);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.stdin(std::process::Stdio::null());
    c
}

#[cfg(windows)]
#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(h: *mut std::ffi::c_void) -> i32;
    fn NtResumeProcess(h: *mut std::ffi::c_void) -> i32;
}

/// Pause or continue a child immediately. Its memory, including VRAM, stays allocated.
pub fn set_suspended(c: &std::process::Child, on: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        let h = c.as_raw_handle().cast();
        // SAFETY: the handle belongs to `c`, which outlives this call.
        unsafe {
            if on {
                NtSuspendProcess(h);
            } else {
                NtResumeProcess(h);
            }
        }
    }
}

/// Tie a child to this process, so a crash here cannot leave it running.
pub fn kill_with_parent(c: &std::process::Child) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::sync::OnceLock;
        use windows_sys::Win32::System::JobObjects::*;
        static JOB: OnceLock<usize> = OnceLock::new();
        // SAFETY: plain Win32 calls with valid pointers. The job handle is deliberately kept
        // open for the life of the process; closing it is what ends the children.
        unsafe {
            let job = *JOB.get_or_init(|| {
                let j = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(j, JobObjectExtendedLimitInformation, (&raw const i).cast(), size_of_val(&i) as u32);
                j as usize
            });
            AssignProcessToJobObject(job as _, c.as_raw_handle() as _);
        }
    }
}
