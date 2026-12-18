//! What only the operating system can tell: which files a program has open
//! for writing, which network connections it holds, how it ended. And the
//! one thing that acts: stopping a program, only when the person asks.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

/// A network connection a program holds open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conn {
    /// "104.18.12.5:443"
    pub remote: String,
    /// To this computer itself (a local database, a local server).
    pub local: bool,
}

/// The files the programs `pids` have open for writing.
pub fn open_files(pids: &HashSet<u32>) -> Vec<(u32, PathBuf)> {
    if pids.is_empty() {
        return Vec::new();
    }
    #[cfg(windows)]
    {
        windows::open_files(pids)
    }
    #[cfg(target_os = "linux")]
    {
        linux::open_files(pids)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Whether `open_files` works on this system.
pub fn sees_open_files() -> bool {
    cfg!(any(windows, target_os = "linux"))
}

/// Established TCP connections, by program.
pub fn connections(pids: &HashSet<u32>) -> HashMap<u32, Vec<Conn>> {
    if pids.is_empty() {
        return HashMap::new();
    }
    #[cfg(windows)]
    {
        windows::connections(pids)
    }
    #[cfg(target_os = "linux")]
    {
        linux::connections(pids)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        HashMap::new()
    }
}

/// Keeps an eye on programs so that, when one ends, its exit code is known.
/// On Windows that works for any program; elsewhere only the end is seen.
#[derive(Default)]
pub struct Exits {
    #[cfg(windows)]
    inner: windows::Exits,
}

impl Exits {
    pub fn watch(&mut self, pid: u32) {
        #[cfg(windows)]
        self.inner.watch(pid);
        #[cfg(not(windows))]
        let _ = pid;
    }

    /// The exit code of `pid` if it has ended and was watched.
    pub fn take(&mut self, pid: u32) -> Option<i64> {
        #[cfg(windows)]
        {
            self.inner.take(pid)
        }
        #[cfg(not(windows))]
        {
            let _ = pid;
            None
        }
    }

    /// Lets go of programs no longer of interest.
    pub fn keep_only(&mut self, pids: &HashSet<u32>) {
        #[cfg(windows)]
        self.inner.keep_only(pids);
        #[cfg(not(windows))]
        let _ = pids;
    }
}

/// Stops one program. Only ever called when the person asked for it.
pub fn stop(pid: u32) -> bool {
    #[cfg(windows)]
    {
        windows::stop(pid)
    }
    #[cfg(unix)]
    {
        // SIGTERM: the program may still clean up.
        std::process::Command::new("kill")
            .arg(pid.to_string())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}
