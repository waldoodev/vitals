//! Windows: open files through the system's handle list, connections
//! through the TCP tables, exit codes through a handle held on the program.
//!
//! Nothing here changes the programs looked at. A handle is copied into
//! this program to ask for its file name, and closed again. Asking for the
//! name of a pipe can hang for ever, so only real disk files are asked, and
//! the asking happens on a helper thread with a time limit.

use super::Conn;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Handle = *mut c_void;

const PROCESS_DUP_HANDLE: u32 = 0x0040;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const DUPLICATE_SAME_ACCESS: u32 = 0x2;
const FILE_TYPE_DISK: u32 = 1;
const STILL_ACTIVE: u32 = 259;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
const SYSTEM_EXTENDED_HANDLE_INFORMATION: u32 = 64;
/// FILE_WRITE_DATA | FILE_APPEND_DATA
const WRITE_ACCESS: u32 = 0x2 | 0x4;
const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
const TCP_TABLE_OWNER_PID_ALL: u32 = 5;
const MIB_TCP_STATE_ESTAB: u32 = 5;
const MIB_TCP_STATE_LISTEN: u32 = 2;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetCurrentProcessId() -> u32;
    fn DuplicateHandle(
        source_process: Handle,
        source: Handle,
        target_process: Handle,
        target: *mut Handle,
        access: u32,
        inherit: i32,
        options: u32,
    ) -> i32;
    fn GetFileType(handle: Handle) -> u32;
    fn GetFinalPathNameByHandleW(handle: Handle, buffer: *mut u16, length: u32, flags: u32) -> u32;
    fn GetExitCodeProcess(handle: Handle, code: *mut u32) -> i32;
    fn TerminateProcess(handle: Handle, code: u32) -> i32;
    fn GetCurrentThread() -> Handle;
    fn QueryProcessCycleTime(process: Handle, cycles: *mut u64) -> i32;
    fn QueryThreadCycleTime(thread: Handle, cycles: *mut u64) -> i32;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        class: u32,
        info: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn GetExtendedTcpTable(
        table: *mut c_void,
        size: *mut u32,
        order: i32,
        family: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HandleEntry {
    object: *mut c_void,
    pid: usize,
    handle: usize,
    access: u32,
    creator_back_trace_index: u16,
    object_type_index: u16,
    attributes: u32,
    reserved: u32,
}

/// One handle of another program that may be a file it writes.
#[derive(Clone, Copy)]
struct Candidate {
    pid: u32,
    handle: usize,
}

// The raw pointer inside is never followed; it is only an id.
unsafe impl Send for Candidate {}

/// Handles that hung once are not asked again.
static BAD: Mutex<Option<HashSet<(u32, usize)>>> = Mutex::new(None);

/// The system's list of every open handle.
fn all_handles() -> Option<Vec<HandleEntry>> {
    let mut size: usize = 8 << 20;
    loop {
        let mut buffer: Vec<u64> = vec![0; size / 8];
        let mut returned: u32 = 0;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_EXTENDED_HANDLE_INFORMATION,
                buffer.as_mut_ptr().cast(),
                size as u32,
                &mut returned,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            size = (size * 2).max(returned as usize + (1 << 20));
            if size > (512 << 20) {
                return None;
            }
            continue;
        }
        if status < 0 {
            return None;
        }
        let count = buffer[0] as usize;
        let base = unsafe { (buffer.as_ptr() as *const u8).add(16) } as *const HandleEntry;
        let room = (size - 16) / std::mem::size_of::<HandleEntry>();
        let count = count.min(room);
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            out.push(unsafe { std::ptr::read_unaligned(base.add(i)) });
        }
        return Some(out);
    }
}

pub fn open_files(pids: &HashSet<u32>) -> Vec<(u32, PathBuf)> {
    // The kind number of "File" handles: the one of a file this program
    // holds open itself, opened before the list is taken.
    let me = unsafe { GetCurrentProcessId() } as usize;
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let Ok(own) = std::fs::File::open(&exe) else {
        return Vec::new();
    };
    let own_handle = {
        use std::os::windows::io::AsRawHandle;
        own.as_raw_handle() as usize
    };
    let Some(handles) = all_handles() else {
        return Vec::new();
    };
    let Some(file_kind) = handles
        .iter()
        .find(|h| h.pid == me && h.handle == own_handle)
        .map(|h| h.object_type_index)
    else {
        return Vec::new();
    };
    drop(own);
    let bad = BAD
        .lock()
        .map(|b| b.clone().unwrap_or_default())
        .unwrap_or_default();
    let candidates: Vec<Candidate> = handles
        .iter()
        .filter(|h| {
            h.object_type_index == file_kind
                && h.access & WRITE_ACCESS != 0
                && pids.contains(&(h.pid as u32))
                && !bad.contains(&(h.pid as u32, h.handle))
        })
        .map(|h| Candidate {
            pid: h.pid as u32,
            handle: h.handle,
        })
        .take(2000)
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    // Ask on a helper thread; if one handle hangs, give up on it and on
    // the rest of this round.
    let current: Arc<Mutex<Option<(u32, usize)>>> = Arc::new(Mutex::new(None));
    let (send, receive) = mpsc::channel();
    {
        let current = Arc::clone(&current);
        std::thread::spawn(move || {
            let mut opened: HashMap<u32, usize> = HashMap::new();
            for candidate in candidates {
                if let Ok(mut c) = current.lock() {
                    *c = Some((candidate.pid, candidate.handle));
                }
                let process = *opened.entry(candidate.pid).or_insert_with(|| unsafe {
                    OpenProcess(PROCESS_DUP_HANDLE, 0, candidate.pid) as usize
                });
                if process == 0 {
                    continue;
                }
                if let Some(path) = file_name(process as Handle, candidate.handle) {
                    let _ = send.send((candidate.pid, path));
                }
            }
            for process in opened.values() {
                if *process != 0 {
                    unsafe { CloseHandle(*process as Handle) };
                }
            }
            if let Ok(mut c) = current.lock() {
                *c = None;
            }
        });
    }
    let mut out = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_millis(1500);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match receive.recv_timeout(left) {
            Ok(found) => out.push(found),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(c) = current.lock()
                    && let Some(stuck) = *c
                    && let Ok(mut bad) = BAD.lock()
                {
                    bad.get_or_insert_with(HashSet::new).insert(stuck);
                }
                break;
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The path of a disk file another program holds open, or nothing.
fn file_name(process: Handle, handle: usize) -> Option<PathBuf> {
    let mut copy: Handle = std::ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            process,
            handle as Handle,
            GetCurrentProcess(),
            &mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 || copy.is_null() {
        return None;
    }
    let mut result = None;
    if unsafe { GetFileType(copy) } == FILE_TYPE_DISK {
        let mut buffer = vec![0u16; 1024];
        let len =
            unsafe { GetFinalPathNameByHandleW(copy, buffer.as_mut_ptr(), buffer.len() as u32, 0) };
        if len > 0 && (len as usize) < buffer.len() {
            let text = String::from_utf16_lossy(&buffer[..len as usize]);
            let text = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{rest}")
            } else if let Some(rest) = text.strip_prefix(r"\\?\") {
                rest.to_string()
            } else {
                text
            };
            result = Some(PathBuf::from(text));
        }
    }
    unsafe { CloseHandle(copy) };
    result
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Tcp4Row {
    state: u32,
    local_addr: u32,
    local_port: u32,
    remote_addr: u32,
    remote_port: u32,
    pid: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Tcp6Row {
    local_addr: [u8; 16],
    local_scope: u32,
    local_port: u32,
    remote_addr: [u8; 16],
    remote_scope: u32,
    remote_port: u32,
    state: u32,
    pid: u32,
}

fn tcp_table(family: u32) -> Option<Vec<u32>> {
    let mut size: u32 = 0;
    let first = unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            family,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if first != ERROR_INSUFFICIENT_BUFFER && first != 0 {
        return None;
    }
    for _ in 0..4 {
        size += 4096;
        let mut buffer: Vec<u32> = vec![0; size as usize / 4 + 1];
        let mut got = size;
        let status = unsafe {
            GetExtendedTcpTable(
                buffer.as_mut_ptr().cast(),
                &mut got,
                0,
                family,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if status == 0 {
            return Some(buffer);
        }
        if status != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
        size = got;
    }
    None
}

fn port(raw: u32) -> u16 {
    u16::from_be(raw as u16)
}

pub fn connections(pids: &HashSet<u32>) -> HashMap<u32, Vec<Conn>> {
    let mut out: HashMap<u32, Vec<Conn>> = HashMap::new();
    if let Some(buffer) = tcp_table(AF_INET) {
        let count = buffer[0] as usize;
        let rows = unsafe { buffer.as_ptr().add(1) } as *const Tcp4Row;
        let room = (buffer.len() - 1) * 4 / std::mem::size_of::<Tcp4Row>();
        for i in 0..count.min(room) {
            let row = unsafe { std::ptr::read_unaligned(rows.add(i)) };
            if row.state != MIB_TCP_STATE_ESTAB || !pids.contains(&row.pid) {
                continue;
            }
            let ip = std::net::Ipv4Addr::from(u32::from_be(row.remote_addr));
            out.entry(row.pid).or_default().push(Conn {
                remote: format!("{ip}:{}", port(row.remote_port)),
                local: ip.is_loopback(),
            });
        }
    }
    if let Some(buffer) = tcp_table(AF_INET6) {
        let count = buffer[0] as usize;
        let rows = unsafe { buffer.as_ptr().add(1) } as *const Tcp6Row;
        let room = (buffer.len() - 1) * 4 / std::mem::size_of::<Tcp6Row>();
        for i in 0..count.min(room) {
            let row = unsafe { std::ptr::read_unaligned(rows.add(i)) };
            if row.state != MIB_TCP_STATE_ESTAB || !pids.contains(&row.pid) {
                continue;
            }
            let ip = std::net::Ipv6Addr::from(row.remote_addr);
            let shown = match ip.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => format!("[{ip}]"),
            };
            out.entry(row.pid).or_default().push(Conn {
                remote: format!("{shown}:{}", port(row.remote_port)),
                local: ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
            });
        }
    }
    out
}

/// Git Bash programs hand Windows their exit code times 256 (exit 1 shows
/// as 256). Back to the code the program gave.
fn plain_exit_code(code: i64) -> i64 {
    if code > 255 && code % 256 == 0 && code / 256 <= 255 {
        code / 256
    } else {
        code
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn git_bash_exit_codes_are_read_back() {
        assert_eq!(super::plain_exit_code(256), 1);
        assert_eq!(super::plain_exit_code(512), 2);
        assert_eq!(super::plain_exit_code(1), 1);
        assert_eq!(super::plain_exit_code(0), 0);
        assert_eq!(super::plain_exit_code(-1073741510), -1073741510);
    }
}

/// The ports each program listens on: servers.
pub fn listening(pids: &HashSet<u32>) -> HashMap<u32, Vec<u16>> {
    let mut out: HashMap<u32, Vec<u16>> = HashMap::new();
    let mut add = |pid: u32, port: u16| {
        let ports = out.entry(pid).or_default();
        if !ports.contains(&port) {
            ports.push(port);
        }
    };
    if let Some(buffer) = tcp_table(AF_INET) {
        let count = buffer[0] as usize;
        let rows = unsafe { buffer.as_ptr().add(1) } as *const Tcp4Row;
        let room = (buffer.len() - 1) * 4 / std::mem::size_of::<Tcp4Row>();
        for i in 0..count.min(room) {
            let row = unsafe { std::ptr::read_unaligned(rows.add(i)) };
            if row.state == MIB_TCP_STATE_LISTEN && pids.contains(&row.pid) {
                add(row.pid, port(row.local_port));
            }
        }
    }
    if let Some(buffer) = tcp_table(AF_INET6) {
        let count = buffer[0] as usize;
        let rows = unsafe { buffer.as_ptr().add(1) } as *const Tcp6Row;
        let room = (buffer.len() - 1) * 4 / std::mem::size_of::<Tcp6Row>();
        for i in 0..count.min(room) {
            let row = unsafe { std::ptr::read_unaligned(rows.add(i)) };
            if row.state == MIB_TCP_STATE_LISTEN && pids.contains(&row.pid) {
                add(row.pid, port(row.local_port));
            }
        }
    }
    out
}

/// A handle held on each watched program, to read its exit code when it ends.
#[derive(Default)]
pub struct Exits {
    held: HashMap<u32, usize>,
    ended: HashMap<u32, i64>,
}

impl Exits {
    pub fn watch(&mut self, pid: u32) {
        if self.held.contains_key(&pid) || self.ended.contains_key(&pid) {
            return;
        }
        let handle =
            unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !handle.is_null() {
            self.held.insert(pid, handle as usize);
        }
    }

    pub fn take(&mut self, pid: u32) -> Option<i64> {
        if let Some(code) = self.ended.get(&pid) {
            return Some(*code);
        }
        let handle = *self.held.get(&pid)?;
        let mut code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(handle as Handle, &mut code) };
        if ok == 0 || code == STILL_ACTIVE {
            return None;
        }
        unsafe { CloseHandle(handle as Handle) };
        self.held.remove(&pid);
        let code = plain_exit_code(i64::from(code as i32));
        self.ended.insert(pid, code);
        Some(code)
    }

    pub fn keep_only(&mut self, pids: &HashSet<u32>) {
        let drop: Vec<u32> = self
            .held
            .keys()
            .filter(|p| !pids.contains(p))
            .copied()
            .collect();
        for pid in drop {
            if let Some(handle) = self.held.remove(&pid) {
                unsafe { CloseHandle(handle as Handle) };
            }
        }
        self.ended.retain(|pid, _| pids.contains(pid));
    }
}

impl Drop for Exits {
    fn drop(&mut self) {
        for handle in self.held.values() {
            unsafe { CloseHandle(*handle as Handle) };
        }
    }
}

pub fn cpu_cycles(pid: u32) -> Option<u64> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut cycles = 0;
    let ok = unsafe { QueryProcessCycleTime(handle, &mut cycles) } != 0;
    unsafe { CloseHandle(handle) };
    ok.then_some(cycles)
}

/// The counter runs at a fixed speed. This thread finds it out by being
/// busy for a millisecond, and takes the best of a few tries in case it was
/// interrupted.
pub fn cycles_per_ms() -> f64 {
    static SPEED: OnceLock<f64> = OnceLock::new();
    *SPEED.get_or_init(|| {
        let me = unsafe { GetCurrentThread() };
        (0..3)
            .map(|_| {
                let (mut before, mut after) = (0u64, 0u64);
                let clock = Instant::now();
                unsafe { QueryThreadCycleTime(me, &mut before) };
                while clock.elapsed() < Duration::from_millis(1) {}
                unsafe { QueryThreadCycleTime(me, &mut after) };
                after.saturating_sub(before) as f64 / (clock.elapsed().as_secs_f64() * 1000.0)
            })
            .fold(1.0, f64::max)
    })
}

pub fn stop(pid: u32) -> bool {
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let ok = unsafe { TerminateProcess(handle, 1) } != 0;
    unsafe { CloseHandle(handle) };
    ok
}
