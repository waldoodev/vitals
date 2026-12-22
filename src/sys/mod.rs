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
    /// "203.0.113.7:443"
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

/// The ports each program listens on, by program: servers, which may be
/// quiet for hours and are fine.
pub fn listening(pids: &HashSet<u32>) -> HashMap<u32, Vec<u16>> {
    if pids.is_empty() {
        return HashMap::new();
    }
    #[cfg(windows)]
    {
        windows::listening(pids)
    }
    #[cfg(target_os = "linux")]
    {
        linux::listening(pids)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        HashMap::new()
    }
}

/// Whether `connections` and `listening` work on this system.
pub fn sees_network() -> bool {
    cfg!(any(windows, target_os = "linux"))
}

/// Socket number -> port, for the listening rows of /proc/net/tcp(6).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_listening(text: &str) -> Vec<(u64, u16)> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        // State 0A is LISTEN.
        if words.len() < 10 || words[3] != "0A" {
            continue;
        }
        let port = words[1]
            .rsplit_once(':')
            .and_then(|(_, p)| u16::from_str_radix(p, 16).ok());
        if let (Some(port), Ok(inode)) = (port, words[9].parse::<u64>()) {
            out.push((inode, port));
        }
    }
    out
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

/// Processor cycles a program has used in its whole life. Only Windows needs
/// them: its clock for processor time moves in steps of 15.6 ms and misses
/// most of the short work a quiet program does.
pub fn cpu_cycles(pid: u32) -> Option<u64> {
    #[cfg(windows)]
    {
        windows::cpu_cycles(pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        None
    }
}

/// How many of those cycles make a millisecond.
pub fn cycles_per_ms() -> f64 {
    #[cfg(windows)]
    {
        windows::cycles_per_ms()
    }
    #[cfg(not(windows))]
    {
        1.0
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_rows_of_proc_net_tcp_are_read() {
        let text = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F40 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41123 1 0000000000000000 100 0 0 10 0
   1: 0100007F:8C2A 0100007F:1F40 01 00000000:00000000 00:00000000 00000000  1000        0 41200 1 0000000000000000 20 4 30 10 -1";
        // Port 0x1F40 = 8000 listens; the second row is a connection.
        assert_eq!(parse_listening(text), vec![(41123, 8000)]);
    }

    /// Work far below one step of the usual clock is counted.
    #[cfg(windows)]
    #[test]
    fn short_work_is_counted_in_cycles() {
        let me = std::process::id();
        let spin = |ms: u64| {
            let clock = std::time::Instant::now();
            while clock.elapsed() < std::time::Duration::from_millis(ms) {}
        };
        let before = cpu_cycles(me).expect("this program");
        for _ in 0..10 {
            spin(2);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        let used = (cpu_cycles(me).expect("this program") - before) as f64 / cycles_per_ms();
        // Other tests run at the same time, so there may be more.
        assert!(used >= 15.0, "{used} ms");
        assert_eq!(cpu_cycles(u32::MAX - 3), None);
    }

    /// This test program listens on a port, and is seen doing it.
    #[test]
    fn a_program_that_listens_is_seen() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = server.local_addr().expect("addr").port();
        if !sees_network() {
            return;
        }
        let me = std::process::id();
        let found = listening(&HashSet::from([me]));
        assert!(
            found.get(&me).is_some_and(|ports| ports.contains(&port)),
            "{found:?} should have {port}"
        );
    }
}
