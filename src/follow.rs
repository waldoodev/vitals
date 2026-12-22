//! Following a file a program writes: what is new since the last look.
//!
//! The file is opened for reading only, and on Windows with every sharing
//! right, so the program writing it never notices.

use crate::classify::Reader;
use crate::util;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// At most this much is read in one look, so a program that prints a flood
/// cannot hold the window up.
const MAX_READ: u64 = 1 << 20;
/// A line longer than this is cut.
const MAX_LINE: usize = 4000;

pub struct Follow {
    pub path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
    /// Holds data, not text (a database, a picture): only its size is followed.
    pub binary: bool,
    pub size: u64,
    /// When the file was last written, by the file's own clock.
    pub modified: Option<i64>,
    started: bool,
    pub missing: bool,
    /// An agent's transcript: each line is turned into what the agent did.
    pub transcript: bool,
    /// Knows the lines so far: what is news in the next one.
    pub reader: Reader,
}

#[derive(Default)]
pub struct Fresh {
    /// New bytes since the last look (none on the first look).
    pub bytes: u64,
    pub lines: Vec<String>,
    /// Lines from before the first look: shown, not counted.
    pub backlog: bool,
}

impl Follow {
    pub fn new(path: PathBuf) -> Follow {
        Follow {
            path,
            offset: 0,
            partial: Vec::new(),
            binary: false,
            size: 0,
            modified: None,
            started: false,
            missing: false,
            transcript: false,
            reader: Reader::default(),
        }
    }

    /// The last line, if it has no newline yet: how prompts are printed.
    pub fn pending_text(&self) -> Option<String> {
        if self.partial.is_empty() || self.partial.len() > 1000 {
            return None;
        }
        let text = String::from_utf8_lossy(&self.partial);
        let text = crate::util::strip_ansi(&text);
        (!text.trim().is_empty()).then_some(text)
    }

    pub fn is_transcript(&self) -> bool {
        self.transcript
    }

    /// Follows a subagent's transcript, showing what it does step by step.
    pub fn transcript(path: PathBuf) -> Follow {
        Follow {
            transcript: true,
            ..Follow::new(path)
        }
    }

    pub fn name(&self) -> &str {
        self.path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("?")
    }

    /// What is new. The first look reads the last `backlog` bytes, so there
    /// is something to show at once; those are not counted as new.
    pub fn poll(&mut self, backlog: u64) -> Fresh {
        let mut fresh = Fresh::default();
        let Ok(meta) = std::fs::metadata(&self.path) else {
            self.missing = true;
            return fresh;
        };
        self.missing = false;
        let size = meta.len();
        self.modified = meta.modified().ok().map(util::unix_of);
        let first = !self.started;
        fresh.backlog = first;
        if first {
            self.started = true;
            self.offset = size.saturating_sub(backlog);
        }
        if size < self.offset {
            // Emptied or replaced: start again from the top.
            self.offset = 0;
            self.partial.clear();
            self.reader = Reader::default();
        }
        self.size = size;
        if size == self.offset {
            return fresh;
        }
        let want = (size - self.offset).min(MAX_READ);
        let Some(chunk) = read_at(&self.path, self.offset, want) else {
            return fresh;
        };
        let from_middle = first && self.offset > 0;
        self.reader.late |= from_middle;
        self.offset += chunk.len() as u64;
        if !first {
            fresh.bytes = chunk.len() as u64;
        }
        if first && looks_binary(&chunk) {
            self.binary = true;
        }
        if self.binary {
            return fresh;
        }
        self.partial.extend_from_slice(&chunk);
        let transcript = self.transcript;
        let cut = self
            .partial
            .iter()
            .rposition(|b| *b == b'\n' || (!transcript && *b == b'\r'));
        let whole: Vec<u8> = match cut {
            Some(at) => {
                let rest = self.partial.split_off(at + 1);
                std::mem::replace(&mut self.partial, rest)
            }
            None if !transcript && self.partial.len() > MAX_LINE * 4 => {
                std::mem::take(&mut self.partial)
            }
            None if self.partial.len() > (16 << 20) => {
                self.partial.clear();
                Vec::new()
            }
            None => Vec::new(),
        };
        let text = String::from_utf8_lossy(&whole);
        if transcript {
            let mut lines: Vec<String> = text
                .split('\n')
                .skip(usize::from(from_middle))
                .flat_map(crate::claude::summarize_line)
                .collect();
            if lines.len() > 400 {
                lines.drain(..lines.len() - 400);
            }
            fresh.lines = lines;
            return fresh;
        }
        let mut lines: Vec<String> = text
            .split(['\n', '\r'])
            .map(|line| util::strip_ansi(line).trim_end().to_string())
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                if line.len() > MAX_LINE {
                    util::fit(&line, MAX_LINE)
                } else {
                    line
                }
            })
            .collect();
        if from_middle && !lines.is_empty() {
            // The first line was cut where the backlog began.
            lines.remove(0);
        }
        fresh.lines = lines;
        fresh
    }
}

fn read_at(path: &Path, offset: u64, len: u64) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Text has no zero bytes and is mostly readable.
fn looks_binary(chunk: &[u8]) -> bool {
    let sample = &chunk[..chunk.len().min(8192)];
    if sample.is_empty() {
        return false;
    }
    if sample.contains(&0) {
        return true;
    }
    let odd = sample
        .iter()
        .filter(|b| **b < 0x09 || (**b > 0x0d && **b < 0x20))
        .count();
    odd * 10 > sample.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_new_lines_are_given_and_half_lines_wait() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.log");
        std::fs::write(&path, "old 1\nold 2\n").unwrap();
        let mut follow = Follow::new(path.clone());
        let first = follow.poll(1 << 16);
        assert_eq!(first.lines, ["old 1", "old 2"]);
        assert_eq!(first.bytes, 0);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(file, "new 1\nhalf").unwrap();
        let second = follow.poll(1 << 16);
        assert_eq!(second.lines, ["new 1"]);
        assert_eq!(second.bytes, 10);
        write!(file, " done\r50%\r60%\n").unwrap();
        let third = follow.poll(1 << 16);
        assert_eq!(third.lines, ["half done", "50%", "60%"]);
    }

    #[test]
    fn a_file_that_was_emptied_is_read_from_the_top() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.log");
        std::fs::write(&path, "a long first run\n").unwrap();
        let mut follow = Follow::new(path.clone());
        follow.poll(1 << 16);
        std::fs::write(&path, "b\n").unwrap();
        assert_eq!(follow.poll(1 << 16).lines, ["b"]);
    }

    #[test]
    fn data_files_are_only_measured() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.db");
        std::fs::write(&path, [0u8, 1, 2, 3, 0, 0, 9]).unwrap();
        let mut follow = Follow::new(path);
        assert!(follow.poll(1 << 16).lines.is_empty());
        assert!(follow.binary);
    }
}
