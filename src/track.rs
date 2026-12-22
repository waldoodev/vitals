//! Optional tee for programs whose output would be private to the agent.
//! Only the latest numeric observation is shared with another Vitals process.
use crate::progress::{Counters, Progress};
use crate::{store, util};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

fn path(home: &Path, pid: u32) -> PathBuf {
    home.join("progress").join(format!("{pid}.json"))
}
// A missing report leaves other observations intact. An explicit JSON null
// means the program entered a new stage and the old counter no longer applies.
pub fn read(home: &Path, pid: u32, started: i64) -> Option<Option<Progress>> {
    let bytes = std::fs::read(path(home, pid)).ok()?;
    let report: Option<Progress> = serde_json::from_slice(&bytes).ok()?;
    if let Some(p) = &report
        && (p.changed_at < started || p.changed_at > util::now() || p.percent > 100)
    {
        return None;
    }
    Some(report)
}

#[derive(Default)]
struct Stream {
    pending: Vec<u8>,
    counters: Counters,
}
impl Stream {
    fn feed(&mut self, bytes: &[u8], slot: &mut Option<Progress>, source: usize, at: i64) {
        for &b in bytes {
            if b == b'\n' || b == b'\r' {
                let line = util::strip_ansi(&String::from_utf8_lossy(&self.pending));
                self.counters.read(slot, &line, at, source);
                self.pending.clear();
            } else if self.pending.len() < 4096 {
                self.pending.push(b)
            }
        }
        // tqdm redraws with a leading carriage return and no line ending.
        if self.pending.contains(&b'%') {
            let line = util::strip_ansi(&String::from_utf8_lossy(&self.pending));
            self.counters.read(slot, &line, at, source);
        }
    }
}

fn tee(
    mut input: impl Read,
    mut out: impl Write,
    source: usize,
    shared: Arc<Mutex<Option<Progress>>>,
) {
    let mut stream = Stream::default();
    let mut buf = [0u8; 8192];
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let _ = out.write_all(&buf[..n]).and_then(|_| out.flush());
        if let Ok(mut slot) = shared.lock() {
            stream.feed(&buf[..n], &mut slot, source, util::now());
        }
    }
}
pub fn run(args: Vec<std::ffi::OsString>) -> i32 {
    let mut child = match Command::new(&args[0])
        .args(&args[1..])
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("vitals: could not start program: {e}");
            return 1;
        }
    };
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let latest = Arc::new(Mutex::new(None));
    let out = latest.clone();
    let err = latest.clone();
    let out_task = std::thread::spawn(move || tee(stdout, std::io::stdout(), 0, out));
    let err_task = std::thread::spawn(move || tee(stderr, std::io::stderr(), 1, err));
    let location = path(&store::data_dir(), std::process::id());
    let mut last = None;
    let status = loop {
        match child.try_wait() {
            Ok(None) => {}
            Ok(Some(s)) => break s.code().unwrap_or(1),
            Err(e) => {
                eprintln!("vitals: could not wait for program: {e}");
                break 1;
            }
        }
        let current = latest.lock().unwrap().clone();
        if last != current && store::write_json(&location, &current).is_ok() {
            last = current;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    // A background descendant can inherit the pipes. Don't wait for it forever.
    for _ in 0..50 {
        if out_task.is_finished() && err_task.is_finished() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10))
    }
    let _ = std::fs::remove_file(location);
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_tqdm_and_newlines() {
        let mut s = Stream::default();
        let mut p = None;
        s.feed(b"picked 1 of 5\n\r 40%|####| 2/5 [0:0", &mut p, 1, 7);
        assert_eq!(p.as_ref().unwrap().percent, 40);
        s.feed(b"1]\r 60%|######| 3/5 [00:01]", &mut p, 1, 8);
        assert_eq!(p.unwrap().done, Some(3));
    }
}
