//! Linux: open files and sockets through /proc.

use super::Conn;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

pub fn open_files(pids: &HashSet<u32>) -> Vec<(u32, PathBuf)> {
    let mut out = Vec::new();
    for pid in pids {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            if !target.is_absolute() || target.starts_with("/dev") || target.starts_with("/proc") {
                continue;
            }
            let fd = entry.file_name();
            let info =
                std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{}", fd.to_string_lossy()))
                    .unwrap_or_default();
            let flags = info
                .lines()
                .find_map(|l| l.strip_prefix("flags:"))
                .and_then(|v| u32::from_str_radix(v.trim(), 8).ok())
                .unwrap_or(0);
            // O_WRONLY or O_RDWR
            if flags & 0o3 != 0 {
                out.push((*pid, target));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn connections(pids: &HashSet<u32>) -> HashMap<u32, Vec<Conn>> {
    // Socket number -> remote address, for established connections.
    let mut sockets: HashMap<u64, Conn> = HashMap::new();
    for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.len() < 10 || words[3] != "01" {
                continue;
            }
            let Ok(inode) = words[9].parse::<u64>() else {
                continue;
            };
            if let Some(conn) = remote(words[2], v6) {
                sockets.insert(inode, conn);
            }
        }
    }
    let mut out: HashMap<u32, Vec<Conn>> = HashMap::new();
    for pid in pids {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            let text = target.to_string_lossy();
            let Some(inode) = text
                .strip_prefix("socket:[")
                .and_then(|t| t.strip_suffix(']'))
                .and_then(|t| t.parse::<u64>().ok())
            else {
                continue;
            };
            if let Some(conn) = sockets.get(&inode) {
                out.entry(*pid).or_default().push(conn.clone());
            }
        }
    }
    out
}

/// The ports each program listens on: servers.
pub fn listening(pids: &HashSet<u32>) -> HashMap<u32, Vec<u16>> {
    let mut sockets: HashMap<u64, u16> = HashMap::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(file) {
            sockets.extend(super::parse_listening(&text));
        }
    }
    let mut out: HashMap<u32, Vec<u16>> = HashMap::new();
    for pid in pids {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            let text = target.to_string_lossy();
            let Some(inode) = text
                .strip_prefix("socket:[")
                .and_then(|t| t.strip_suffix(']'))
                .and_then(|t| t.parse::<u64>().ok())
            else {
                continue;
            };
            if let Some(port) = sockets.get(&inode) {
                let ports = out.entry(*pid).or_default();
                if !ports.contains(port) {
                    ports.push(*port);
                }
            }
        }
    }
    out
}

fn remote(field: &str, v6: bool) -> Option<Conn> {
    let (addr, port) = field.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    if v6 {
        if addr.len() != 32 {
            return None;
        }
        let mut bytes = [0u8; 16];
        for (i, chunk) in bytes.chunks_mut(4).enumerate() {
            let word = u32::from_str_radix(&addr[i * 8..i * 8 + 8], 16).ok()?;
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        let ip = std::net::Ipv6Addr::from(bytes);
        let (shown, local) = match ip.to_ipv4_mapped() {
            Some(v4) => (v4.to_string(), v4.is_loopback()),
            None => (format!("[{ip}]"), ip.is_loopback()),
        };
        Some(Conn {
            remote: format!("{shown}:{port}"),
            local,
        })
    } else {
        let raw = u32::from_str_radix(addr, 16).ok()?;
        let ip = std::net::Ipv4Addr::from(raw.to_le_bytes());
        Some(Conn {
            remote: format!("{ip}:{port}"),
            local: ip.is_loopback(),
        })
    }
}
