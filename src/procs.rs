//! Every program running on the computer, and who started whom.
//!
//! The parent a system reports is not always enough. On Windows a parent
//! that has ended leaves its children with no known parent, and the number
//! of a dead parent can be given to an unrelated program later. Programs
//! started from Git Bash go through short-lived helper processes, so their
//! Windows parent is usually gone. So the family tree is put together from
//! three sources: the parent the system reports (checked against start
//! times), Git Bash's own process list (which keeps the real tree), and what
//! this program remembers from earlier looks.

use crate::{sys, util};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Dead programs are remembered this long, so the tree through them holds.
const KEEP_DEAD: i64 = 6 * 3600;

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    /// The parent as the system reported it, unchecked.
    raw_parent: Option<u32>,
    /// The parent as far as this program can tell.
    pub parent: Option<u32>,
    pub name: String,
    pub cmd: String,
    pub exe: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    /// The AI agent that started it, from the mark in its environment.
    pub mark: Option<crate::agents::Mark>,
    /// Whether its environment has been read (once is enough).
    env_read: bool,
    /// When it started, in seconds since 1970.
    pub start: i64,
    /// Percent of one processor core, over the last look.
    pub cpu: f32,
    /// Bytes read and written on disk since the last look.
    pub io: u64,
    /// Processor time used in its whole life, in milliseconds.
    pub cpu_time: u64,
    /// Bytes read and written in its whole life.
    pub io_total: u64,
    pub memory: u64,
    pub alive: bool,
    pub ended_at: Option<i64>,
}

impl Proc {
    /// Whether its environment could be read (for the agent mark).
    pub fn env_read(&self) -> bool {
        self.env_read
    }
}

/// How much processor a program has used in its whole life: in cycles where
/// the system counts them, else in milliseconds. Only the difference of two
/// readings means anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct CpuUsed {
    count: u64,
    cycles: bool,
}

impl CpuUsed {
    /// Milliseconds used since an `earlier` reading.
    pub fn since(self, earlier: CpuUsed) -> u64 {
        if self.cycles != earlier.cycles {
            return 0;
        }
        self.minus(earlier.count)
    }

    /// Milliseconds used in its whole life.
    pub fn whole(self) -> u64 {
        self.minus(0)
    }

    fn minus(self, count: u64) -> u64 {
        let used = self.count.saturating_sub(count);
        if self.cycles {
            (used as f64 / sys::cycles_per_ms()) as u64
        } else {
            used
        }
    }
}

pub struct Procs {
    system: Option<System>,
    pub all: HashMap<u32, Proc>,
    children: HashMap<u32, Vec<u32>>,
    /// Windows process number -> its parent's, from Git Bash's list.
    msys: HashMap<u32, u32>,
    msys_at: Option<Instant>,
    me: u32,
}

impl Default for Procs {
    fn default() -> Self {
        Self::new()
    }
}

impl Procs {
    pub fn new() -> Procs {
        Procs {
            system: System::new().ok(),
            all: HashMap::new(),
            children: HashMap::new(),
            msys: HashMap::new(),
            msys_at: None,
            me: std::process::id(),
        }
    }

    /// For tests: a table made by hand.
    pub fn from_list(list: Vec<Proc>) -> Procs {
        let mut procs = Procs {
            system: None,
            all: list.into_iter().map(|p| (p.pid, p)).collect(),
            children: HashMap::new(),
            msys: HashMap::new(),
            msys_at: None,
            // Never hide a synthetic worker just because the test runner
            // happens to use the same OS-assigned PID.
            me: u32::MAX,
        };
        procs.link();
        procs
    }

    pub fn me(&self) -> u32 {
        self.me
    }

    #[cfg(test)]
    pub fn i_am(mut self, pid: u32) -> Procs {
        self.me = pid;
        self
    }

    /// Reads the finest processor counter there is for `p`.
    pub fn cpu_used(&self, p: &Proc) -> CpuUsed {
        let cycles = self
            .system
            .is_some()
            .then(|| sys::cpu_cycles(p.pid))
            .flatten();
        CpuUsed {
            count: cycles.unwrap_or(p.cpu_time),
            cycles: cycles.is_some(),
        }
    }

    /// Takes a new look at every program.
    pub fn refresh(&mut self) {
        let now = util::now();
        let Some(system) = self.system.as_mut() else {
            return;
        };
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_disk_usage()
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_exe(UpdateKind::OnlyIfNotSet)
                .with_cwd(UpdateKind::OnlyIfNotSet)
                .with_environ(UpdateKind::OnlyIfNotSet),
        );
        let mut seen = HashSet::new();
        for (pid, p) in system.processes() {
            if p.thread_kind().is_some() {
                continue;
            }
            let pid = pid.as_u32();
            let start = p.start_time() as i64;
            seen.insert(pid);
            let disk = p.disk_usage();
            let fresh = Proc {
                pid,
                raw_parent: p.parent().map(|x| x.as_u32()),
                parent: None,
                name: p.name().to_string_lossy().into_owned(),
                cmd: join_args(p.cmd()),
                exe: p.exe().map(PathBuf::from),
                cwd: p.cwd().map(PathBuf::from),
                mark: None,
                env_read: false,
                start,
                cpu: p.cpu_usage(),
                io: disk.read_bytes + disk.written_bytes,
                cpu_time: p.accumulated_cpu_time(),
                io_total: disk
                    .total_read_bytes
                    .saturating_add(disk.total_written_bytes),
                memory: p.memory(),
                alive: true,
                ended_at: None,
            };
            // The agent's mark, read once: an environment that can't be
            // read yet (or ever: another user's program) is tried again.
            let read_mark = |proc: &mut Proc| {
                if !proc.env_read {
                    let env = p.environ();
                    if !env.is_empty() {
                        proc.mark = crate::agents::mark_of(env);
                        proc.env_read = true;
                    }
                }
            };
            match self.all.get_mut(&pid) {
                // The same program as before: keep what was worked out.
                Some(old) if old.alive && (old.start - start).abs() <= 2 => {
                    let parent = old.parent;
                    let mark = old.mark.take();
                    let env_read = old.env_read;
                    *old = Proc {
                        parent,
                        mark,
                        env_read,
                        ..fresh
                    };
                    read_mark(old);
                    if old.cmd.is_empty() {
                        old.cmd = old.name.clone();
                    }
                }
                _ => {
                    let mut fresh = fresh;
                    read_mark(&mut fresh);
                    if fresh.cmd.is_empty() {
                        fresh.cmd = fresh.name.clone();
                    }
                    // The first look gives what it read and wrote in its
                    // whole life. That is only news if it just started.
                    if now - start > 3 {
                        fresh.io = 0;
                    }
                    self.all.insert(pid, fresh);
                }
            }
        }
        for p in self.all.values_mut() {
            if p.alive && !seen.contains(&p.pid) {
                p.alive = false;
                p.ended_at = Some(now);
                p.cpu = 0.0;
                p.io = 0;
            }
        }
        self.all
            .retain(|_, p| p.alive || p.ended_at.is_some_and(|at| now - at < KEEP_DEAD));
        self.read_git_bash();
        self.link();
    }

    /// Works out each parent and the list of children.
    fn link(&mut self) {
        let snapshot: HashMap<u32, (i64, bool)> = self
            .all
            .iter()
            .map(|(pid, p)| (*pid, (p.start, p.alive)))
            .collect();
        let started_before = |parent: u32, child_start: i64| {
            snapshot
                .get(&parent)
                .is_some_and(|(start, _)| *start <= child_start + 1)
        };
        let mut picks = Vec::new();
        for p in self.all.values() {
            // A cached PID can now refer to a completely unrelated, newer
            // process. Revalidate it even when the PID is still in the table.
            if p.parent
                .is_some_and(|pp| pp != p.pid && started_before(pp, p.start))
            {
                continue;
            }
            let pick = p
                .raw_parent
                .filter(|pp| *pp != p.pid && started_before(*pp, p.start))
                .or_else(|| {
                    self.msys
                        .get(&p.pid)
                        .copied()
                        .filter(|pp| *pp != p.pid && started_before(*pp, p.start))
                });
            picks.push((p.pid, pick));
        }
        for (pid, pick) in picks {
            if let Some(p) = self.all.get_mut(&pid) {
                p.parent = pick;
            }
        }
        let living_parent = |p: &Proc| {
            p.raw_parent.filter(|pp| {
                *pp != p.pid
                    && started_before(*pp, p.start)
                    && snapshot.get(pp).is_some_and(|(_, alive)| *alive)
            })
        };
        // Git Bash knows better than a parent that only passed the job on.
        for (child, parent) in &self.msys {
            let Some(mut p) = self.all.get(child) else {
                continue;
            };
            if let Some(above) = living_parent(p) {
                // `env python job.py`: `env` stays to wait for Python, which
                // took its place in Git Bash's list. What started `env` is
                // the parent, and Windows has lost sight of it.
                match self.all.get(&above) {
                    Some(env) if above != *parent && !self.msys.contains_key(&above) => p = env,
                    _ => continue,
                }
                if living_parent(p).is_some() {
                    continue;
                }
            }
            let pid = p.pid;
            if pid != *parent
                && started_before(*parent, p.start)
                && !self.ancestors(*parent).contains(&pid)
                && let Some(p) = self.all.get_mut(&pid)
            {
                p.parent = Some(*parent);
            }
        }
        self.children.clear();
        for p in self.all.values() {
            if let Some(parent) = p.parent {
                self.children.entry(parent).or_default().push(p.pid);
            }
        }
        // Keep sibling order independent of the process table's hash order.
        for kids in self.children.values_mut() {
            kids.sort_unstable();
        }
    }

    pub fn get(&self, pid: u32) -> Option<&Proc> {
        self.all.get(&pid)
    }

    pub fn alive(&self, pid: u32) -> bool {
        self.all.get(&pid).is_some_and(|p| p.alive)
    }

    pub fn alive_list(&self) -> impl Iterator<Item = &Proc> {
        self.all.values().filter(|p| p.alive)
    }

    pub fn children(&self, pid: u32) -> &[u32] {
        self.children.get(&pid).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Every program below `pid`, through ended ones too, nearest first.
    /// Only the living are returned.
    pub fn descendants(&self, pid: u32) -> Vec<u32> {
        self.descendants_except(pid, |_| false)
    }

    /// Walk through dead launchers, pruning entire subtrees at an ownership
    /// boundary. A nested agent and its workers belong to that agent.
    pub(crate) fn descendants_except(&self, pid: u32, skip: impl Fn(u32) -> bool) -> Vec<u32> {
        let mut out = Vec::new();
        let mut queue: VecDeque<u32> = self.children(pid).iter().copied().collect();
        let mut seen = HashSet::from([pid]);
        while let Some(next) = queue.pop_front() {
            if !seen.insert(next) || skip(next) {
                continue;
            }
            if self.alive(next) {
                out.push(next);
            }
            queue.extend(self.children(next).iter().copied());
        }
        out
    }

    /// The nearest living programs below `pid`: its children, and for a
    /// child that has ended, that child's nearest living ones.
    pub fn descendants_direct(&self, pid: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut queue: VecDeque<u32> = self.children(pid).iter().copied().collect();
        let mut seen = HashSet::from([pid]);
        while let Some(next) = queue.pop_front() {
            if !seen.insert(next) {
                continue;
            }
            if self.alive(next) {
                out.push(next);
            } else {
                queue.extend(self.children(next).iter().copied());
            }
        }
        out
    }

    /// The parents of `pid`, nearest first, through ended ones too.
    pub fn ancestors(&self, pid: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut at = pid;
        while let Some(parent) = self.all.get(&at).and_then(|p| p.parent) {
            if parent == pid || out.contains(&parent) || out.len() > 64 {
                break;
            }
            out.push(parent);
            at = parent;
        }
        out
    }

    /// Git Bash keeps its own list of processes with the real parents; ask
    /// its `ps` every few seconds. Only on Windows, only when Git Bash runs.
    fn read_git_bash(&mut self) {
        if !cfg!(windows) {
            return;
        }
        if self
            .msys_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(4))
        {
            return;
        }
        self.msys_at = Some(Instant::now());
        let mut found: Vec<PathBuf> = Vec::new();
        for p in self.all.values().filter(|p| p.alive) {
            let Some(exe) = &p.exe else { continue };
            let name = exe
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name != "bash.exe" && name != "sh.exe" {
                continue;
            }
            let Some(dir) = exe.parent() else { continue };
            // ...\Git\usr\bin\bash.exe has ps.exe beside it; ...\Git\bin\bash.exe
            // is a launcher, and ps.exe is in ..\usr\bin.
            for candidate in [
                dir.join("ps.exe"),
                dir.join("..").join("usr").join("bin").join("ps.exe"),
            ] {
                if candidate.is_file() && !found.iter().any(|f| same_file(f, &candidate)) {
                    found.push(candidate);
                }
            }
            if found.len() >= 3 {
                break;
            }
        }
        let mut msys = HashMap::new();
        for ps in found {
            if let Some(text) = run_quietly(&ps, &["-l"]) {
                msys.extend(parse_msys_ps(&text));
            }
        }
        self.msys = msys;
    }
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Runs a small program without a window and returns what it printed.
fn run_quietly(program: &std::path::Path, args: &[&str]) -> Option<String> {
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Git Bash's `ps -l`: PID PPID PGID WINPID TTY UID STIME COMMAND, with a
/// status letter in front of some lines. Gives Windows child -> parent.
pub fn parse_msys_ps(text: &str) -> HashMap<u32, u32> {
    let mut by_msys: HashMap<u32, (u32, u32)> = HashMap::new();
    for line in text.lines().skip(1) {
        let mut words: Vec<&str> = line.split_whitespace().collect();
        if words.first().is_some_and(|w| w.parse::<u32>().is_err()) {
            words.remove(0);
        }
        if words.len() < 4 {
            continue;
        }
        let (Ok(pid), Ok(ppid), Ok(winpid)) = (
            words[0].parse::<u32>(),
            words[1].parse::<u32>(),
            words[3].parse::<u32>(),
        ) else {
            continue;
        };
        by_msys.insert(pid, (ppid, winpid));
    }
    let mut out = HashMap::new();
    for (ppid, winpid) in by_msys.values() {
        if let Some((_, parent_win)) = by_msys.get(ppid)
            && parent_win != winpid
        {
            out.insert(*winpid, *parent_win);
        }
    }
    out
}

fn join_args(args: &[std::ffi::OsString]) -> String {
    let mut out = String::new();
    for arg in args {
        let arg = arg.to_string_lossy();
        if !out.is_empty() {
            out.push(' ');
        }
        if arg.contains(' ') && !arg.starts_with('"') {
            out.push('"');
            out.push_str(&arg);
            out.push('"');
        } else {
            out.push_str(&arg);
        }
    }
    out
}

/// For tests and the demo: a program as the system would list it.
pub fn fake(pid: u32, parent: Option<u32>, name: &str, cmd: &str, start: i64) -> Proc {
    Proc {
        pid,
        raw_parent: parent,
        parent: None,
        name: name.into(),
        cmd: cmd.into(),
        exe: None,
        cwd: None,
        mark: None,
        env_read: false,
        start,
        cpu: 0.0,
        io: 0,
        cpu_time: 0,
        io_total: 0,
        memory: 0,
        alive: true,
        ended_at: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_bash_list_gives_the_real_parents() {
        let text = "      PID    PPID    PGID     WINPID   TTY         UID    STIME COMMAND
      752       1     752      36952  ?         197609 18:31:12 /usr/bin/bash
      759     752     752      12992  ?         197609 18:31:12 /usr/bin/bash
I     774     759     752      30012  ?         197609 18:31:15 /usr/bin/bash
      788     774     752      18472  ?         197609 18:31:15 /d/venv/Scripts/python
";
        let parents = parse_msys_ps(text);
        assert_eq!(parents.get(&12992), Some(&36952));
        assert_eq!(parents.get(&30012), Some(&12992));
        assert_eq!(parents.get(&18472), Some(&30012));
        assert_eq!(parents.get(&36952), None);
    }

    /// `env X=1 python job.py` in a Git Bash script. Python stands right
    /// under the script in Git Bash's list. In the one of Windows `env` is
    /// between them, and its own parent has ended.
    #[test]
    fn a_program_started_through_env_stays_with_its_script() {
        let mut procs = Procs::from_list(vec![
            fake(5, None, "explorer.exe", "explorer", 10),
            fake(10, Some(5), "bash.exe", "bash queue.sh", 100),
            fake(20, Some(15), "env.exe", "env X=1 python job.py", 160),
            fake(30, Some(20), "python.exe", "python job.py", 160),
            fake(40, Some(10), "sleep.exe", "sleep 20", 170),
        ]);
        assert_eq!(procs.descendants(10), [40]);
        procs.msys = HashMap::from([(30, 10), (40, 10)]);
        procs.link();
        assert_eq!(procs.descendants(10), [20, 40, 30]);
        assert_eq!(procs.ancestors(30), [20, 10, 5]);
        // The next look finds the same.
        procs.link();
        assert_eq!(procs.ancestors(30), [20, 10, 5]);
    }

    #[test]
    fn a_cached_parent_link_is_dropped_when_the_pid_is_reused() {
        let mut procs = Procs::from_list(vec![
            fake(10, None, "codex", "codex", 100),
            fake(20, Some(10), "python", "python job.py", 150),
        ]);
        assert_eq!(procs.children(10), [20]);
        procs
            .all
            .insert(10, fake(10, None, "gemini", "gemini", 300));
        procs.link();
        assert_eq!(procs.get(20).unwrap().parent, None);
        assert!(procs.children(10).is_empty());
    }

    #[test]
    fn a_reused_number_is_not_taken_for_a_parent() {
        // 10 started after 20, so it cannot be 20's parent.
        let procs = Procs::from_list(vec![
            fake(10, None, "chrome.exe", "chrome", 2_000),
            fake(20, Some(10), "python.exe", "python job.py", 1_000),
            fake(30, Some(20), "python.exe", "python worker.py", 1_500),
        ]);
        assert_eq!(procs.get(20).and_then(|p| p.parent), None);
        assert_eq!(procs.get(30).and_then(|p| p.parent), Some(20));
        assert_eq!(procs.descendants(20), vec![30]);
        assert_eq!(procs.ancestors(30), vec![20]);
    }
}
