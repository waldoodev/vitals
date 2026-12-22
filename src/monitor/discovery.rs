//! Resolve ownership in order of evidence. A live process tree wins over
//! a transcript guess. Environment marks and explicit trackers cover work
//! that outlived its launcher. Each pass claims the PIDs it can explain.

mod claude_code;
mod matching;

use super::{ALONE_AFTER, Found, Job, Monitor, Origin, Session, Settings, is_vitals, tracker};
use crate::{
    agents, claude,
    procs::{Proc, Procs},
    util,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use claude_code::{Window, same_command};
use matching::best_command;
pub use matching::squash;

impl Monitor {
    pub(super) fn discover(&mut self, now: i64) -> Vec<Found> {
        let windows = claude_code::windows(&self.settings, &self.procs, &mut self.transcripts, now);
        let mut scan = Scan::new(&self.procs, &self.settings, &self.open, now, &windows);
        scan.jobs = &self.jobs;
        scan.first_look = self.ticks == 1;
        for window in &windows {
            scan.claude_window(window);
        }
        scan.agent_children();
        scan.detached_commands(&windows);
        scan.marked_processes();
        scan.terminal_trackers();
        scan.hide_helpers();
        scan.group_codex();
        self.sessions = scan.sessions;
        self.unsure = scan.unsure;
        self.unlisted = scan.unlisted;
        scan.found
    }

    /// Why a program is in no job, for `vitals why-not`.
    pub fn why_not(&self, pid: u32) -> &'static str {
        let agent_at = |pid: u32| {
            let session = self.sessions.iter().find(|s| s.pid == Some(pid));
            let name = session.map(|s| s.agent.as_str());
            name.or_else(|| agents::agent_of(self.procs.get(pid)?))
        };
        if agent_at(pid).is_some() {
            return "it is an AI agent itself";
        }
        // The nearest agent above, and the program that one started.
        let mut top = pid;
        let agent = self.procs.ancestors(pid).into_iter().find_map(|above| {
            let name = agent_at(above);
            if name.is_none() {
                top = above;
            }
            name.map(|name| (above, name))
        });
        let Some(top) = self.procs.get(top) else {
            return "it has ended";
        };
        if agents::is_helper(top, agent) {
            "it is part of an AI agent, or one of its tool servers"
        } else if agent.is_some() {
            "it has just started, or it is a shell the agent keeps ready"
        } else if top.mark.is_some() {
            "an AI agent started it, and what ran it has just ended. Ask again in a few seconds"
        } else {
            "as far as Vitals can see, no AI agent started it"
        }
    }
}

/// All mutable state here lives for exactly one process snapshot.
struct Scan<'a> {
    procs: &'a Procs,
    settings: &'a Settings,
    /// The jobs as the last look left them.
    jobs: &'a [Job],
    open: &'a HashMap<u32, Vec<PathBuf>>,
    /// Nobody has seen yet which files the programs write.
    first_look: bool,
    now: i64,
    agents: BTreeMap<u32, &'static str>,
    placed: HashSet<u32>,
    unsure: HashSet<String>,
    unlisted: Vec<u32>,
    sessions: Vec<Session>,
    found: Vec<Found>,
}

impl<'a> Scan<'a> {
    fn new(
        procs: &'a Procs,
        settings: &'a Settings,
        open: &'a HashMap<u32, Vec<PathBuf>>,
        now: i64,
        windows: &[Window<'_>],
    ) -> Self {
        // Know all agent boundaries before visiting any of their children.
        let mut agents: BTreeMap<_, _> = procs
            .alive_list()
            .filter_map(|p| agents::agent_of(p).map(|name| (p.pid, name)))
            .collect();
        for window in windows {
            agents.insert(window.pid(), "claude-code");
        }
        Self {
            procs,
            settings,
            jobs: &[],
            open,
            first_look: false,
            now,
            agents,
            placed: HashSet::new(),
            unsure: HashSet::new(),
            unlisted: Vec::new(),
            sessions: Vec::new(),
            found: Vec::new(),
        }
    }

    fn available(&self, pid: u32) -> bool {
        pid != self.procs.me() && !self.agents.contains_key(&pid) && !self.placed.contains(&pid)
    }

    fn inside_job(&self, pid: u32) -> bool {
        self.procs
            .ancestors(pid)
            .into_iter()
            .any(|parent| self.agents.contains_key(&parent) || self.placed.contains(&parent))
    }

    fn children(&self, pid: u32) -> Vec<&'a Proc> {
        let agent = self.agents.get(&pid).map(|&name| (pid, name));
        self.procs
            .descendants_direct(pid)
            .into_iter()
            .filter(|&id| self.available(id))
            .filter_map(|id| self.procs.get(id))
            .filter(|p| self.settings.show_helpers || !agents::is_helper(p, agent))
            .collect()
    }

    fn claim(&mut self, root: u32) -> Vec<u32> {
        let mut pids = vec![root];
        pids.extend(self.procs.descendants_except(root, |pid| {
            self.agents.contains_key(&pid) || self.placed.contains(&pid)
        }));
        self.placed.extend(pids.iter().copied());
        pids
    }

    fn agent_children(&mut self) {
        let registered: HashSet<_> = self.sessions.iter().filter_map(|s| s.pid).collect();
        let agents: Vec<_> = self
            .agents
            .iter()
            .filter(|(pid, _)| !registered.contains(pid))
            .map(|(&pid, &name)| (pid, name))
            .collect();
        for (pid, name) in agents {
            let Some(p) = self.procs.get(pid) else {
                continue;
            };
            let key = format!("{name}:{pid}");
            self.sessions.push(Session {
                key: key.clone(),
                thread: None,
                agent: name.into(),
                pid: Some(pid),
                title: p
                    .cwd
                    .as_ref()
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or_else(|| name.to_owned()),
                cwd: p.cwd.clone(),
                busy: None,
                started: Some(p.start),
                last_activity: None,
            });
            for child in self.children(pid) {
                let pids = self.claim(child.pid);
                if pids.contains(&self.procs.me()) || self.now - child.start < 3 {
                    continue;
                }
                let job = self.process(child, pids, name, Origin::Child, Some(key.clone()));
                self.found.push(job);
            }
        }
    }

    /// The shell line is usually a better name than a transient subprocess.
    /// A Codex sandbox runner can put that line one level deeper.
    fn process(
        &self,
        root: &Proc,
        pids: Vec<u32>,
        agent: &str,
        origin: Origin,
        session: Option<String>,
    ) -> Found {
        let main_pid = self.main_of(&pids);
        let inner = if agents::is_sandbox_runner(&root.name) {
            pids.iter()
                .skip(1)
                .filter_map(|pid| self.procs.get(*pid))
                .find_map(|p| util::inner_command(&p.cmd))
        } else {
            claude::command_in_shell(&root.cmd).or_else(|| util::inner_command(&root.cmd))
        };
        let show_main = origin == Origin::Child || util::is_shell(&root.name);
        let shown = inner
            .as_deref()
            .filter(|line| !claude::is_wrapper(line))
            .or_else(|| {
                main_pid
                    .filter(|&pid| show_main && pid != root.pid)
                    .and_then(|pid| self.procs.get(pid))
                    .map(|p| p.cmd.as_str())
                    .filter(|cmd| !cmd.trim().is_empty() && !claude::is_wrapper(cmd))
            })
            .unwrap_or(&root.cmd);
        Found {
            key: format!("pid:{}:{}", root.pid, root.start),
            orphan: session.is_none(),
            session,
            agent: agent.into(),
            believed_running: origin != Origin::Detached,
            origin,
            title: title("", shown),
            command: inner.unwrap_or_else(|| root.cmd.clone()),
            root: Some(root.pid),
            pids,
            main_pid,
            started: root.start,
            ended: None,
            exit_code: None,
            end_note: None,
            believed_at: None,
            output: None,
            transcript: None,
            by_agent: None,
            ghost_since: None,
            agent_done: None,
        }
    }

    fn detached_commands(&mut self, windows: &[Window<'_>]) {
        let commands: Vec<_> = windows.iter().flat_map(Window::commands).collect();
        let Some(oldest) = commands.iter().map(|(_, c)| c.at).min() else {
            return;
        };
        let mut roots: Vec<_> = self
            .procs
            .alive_list()
            .filter(|p| {
                p.start >= oldest - 5
                    && self.now - p.start >= ALONE_AFTER
                    && self.available(p.pid)
                    && !agents::is_machinery(p)
                    && p.parent.is_none_or(|pp| !self.procs.alive(pp))
                    && p.mark.as_ref().is_none_or(|m| m.agent == "claude-code")
            })
            .collect();
        roots.sort_unstable_by_key(|p| p.pid);
        for root in roots {
            if !self.available(root.pid) || self.inside_job(root.pid) {
                continue;
            }
            let Some((session, command)) = self.command_behind(root, &commands) else {
                continue;
            };
            // A stale PID or a different window must not override a native mark.
            if let Some(pid) = root.mark.as_ref().and_then(|m| m.agent_pid)
                && self.owner(root, "claude-code", pid) != Some(session)
            {
                continue;
            }
            let pids = self.claim(root.pid);
            if pids.contains(&self.procs.me()) {
                continue;
            }
            let mut job = self.process(
                root,
                pids,
                "claude-code",
                Origin::Detached,
                Some(session.into()),
            );
            job.title = title(&command.description, &command.command);
            job.command.clone_from(&command.command);
            self.found.push(job);
        }
    }

    /// The command a program on its own came from. `cd x && python job.py &`
    /// leaves a copy of Claude Code's shell around the job. That one goes by
    /// the command in it, or if it does not show that, by what runs inside.
    fn command_behind<'c>(
        &self,
        root: &Proc,
        commands: &[(&'c str, &'c claude::Command)],
    ) -> Option<(&'c str, &'c claude::Command)> {
        if !claude::is_wrapper(&root.cmd) {
            return best_command(&root.cmd, root.start, commands);
        }
        if let Some(line) = claude::command_in_shell(&root.cmd) {
            let same = commands
                .iter()
                .filter(|(_, c)| c.at <= root.start + 5 && same_command(&c.command, &line));
            return same.max_by_key(|(_, c)| c.at).copied();
        }
        let inside: Vec<&str> = (self.procs.descendants(root.pid).iter())
            .filter_map(|pid| self.procs.get(*pid))
            .map(|p| p.cmd.as_str())
            .filter(|cmd| !claude::is_wrapper(cmd))
            .collect();
        best_command(&inside.join(" ; "), root.start, commands)
    }

    fn owner(&self, root: &Proc, agent: &str, pid: u32) -> Option<&str> {
        self.sessions
            .iter()
            .find(|s| {
                s.pid == Some(pid)
                    && s.agent == agent
                    && self
                        .procs
                        .get(pid)
                        .is_some_and(|p| p.alive && p.start <= root.start + 1)
            })
            .map(|s| s.key.as_str())
    }

    fn marked_processes(&mut self) {
        let unplaced = |p: &Proc| p.alive && p.mark.is_some() && self.available(p.pid);
        let mut roots: Vec<_> = self
            .procs
            .alive_list()
            .filter(|p| {
                unplaced(p)
                    && self.now - p.start >= ALONE_AFTER
                    && !agents::is_helper(p, None)
                    && p.parent
                        .and_then(|pid| self.procs.get(pid))
                        .is_none_or(|pp| !unplaced(pp))
            })
            .collect();
        roots.sort_unstable_by_key(|p| p.pid);
        for root in roots {
            if !self.available(root.pid) || self.inside_job(root.pid) {
                continue;
            }
            let Some(mark) = &root.mark else { continue };
            let pids = self.claim(root.pid);
            if pids.contains(&self.procs.me()) {
                continue;
            }
            let session = mark
                .agent_pid
                .and_then(|pid| self.owner(root, mark.agent, pid))
                .map(str::to_owned);
            let job = self.process(root, pids, mark.agent, Origin::Detached, session);
            self.found.push(job);
        }
    }

    fn terminal_trackers(&mut self) {
        for p in self.procs.alive_list().filter(|p| tracker(p)) {
            if !self.available(p.pid)
                || self.inside_job(p.pid)
                || self
                    .procs
                    .ancestors(p.pid)
                    .iter()
                    .any(|id| self.procs.get(*id).is_some_and(tracker))
            {
                continue;
            }
            let pids = self.claim(p.pid);
            if pids.contains(&self.procs.me()) {
                continue;
            }
            let key = format!("terminal:{}:{}", p.pid, p.start);
            self.sessions.push(Session {
                key: key.clone(),
                thread: None,
                agent: "terminal".into(),
                pid: Some(p.pid),
                title: p
                    .cwd
                    .as_deref()
                    .and_then(Path::file_name)
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Tracked command".into()),
                cwd: p.cwd.clone(),
                busy: None,
                started: Some(p.start),
                last_activity: None,
            });
            let mut job = self.process(p, pids, "terminal", Origin::Child, Some(key));
            job.title = util::short_command(&p.cmd);
            job.main_pid = Some(p.pid);
            job.believed_running = false;
            self.found.push(job);
        }
    }

    fn hide_helpers(&mut self) {
        if self.settings.show_helpers {
            return;
        }
        let procs = self.procs;
        self.found.retain(|f| {
            // Claude Code's wrapper does not say what it runs.
            let itself = is_vitals(&f.command)
                || claude::is_wrapper(&f.command) && only_vitals(procs, &f.pids);
            !itself
                || f.pids
                    .iter()
                    .any(|pid| procs.get(*pid).is_some_and(tracker))
        });
    }

    fn group_codex(&mut self) {
        let mut names = None;
        let mut hosts = HashSet::new();
        for job in self.found.iter_mut().filter(|j| j.agent == "codex") {
            let mut ids = job
                .pids
                .iter()
                .filter_map(|id| self.procs.get(*id)?.mark.as_ref()?.thread.as_deref());
            let Some(id) = ids.next() else { continue };
            if ids.any(|other| other != id) {
                continue;
            }
            let key = format!("codex:{id}");
            if let Some(host) = job.session.replace(key.clone()) {
                hosts.insert(host);
            }
            if self.sessions.iter().any(|s| s.key == key) {
                continue;
            }
            let cwd = job
                .root
                .and_then(|pid| self.procs.get(pid))
                .and_then(|p| p.cwd.clone());
            let title = names
                .get_or_insert_with(crate::codex::titles)
                .get(id)
                .cloned()
                .unwrap_or_else(|| crate::codex::fallback(id, cwd.as_deref()));
            self.sessions.push(Session {
                key,
                thread: Some(id.to_owned()),
                agent: "codex".into(),
                pid: None,
                title,
                cwd,
                busy: None,
                started: None,
                last_activity: None,
            });
        }
        // Shown only while something runs under them.
        self.sessions.retain(|s| {
            let server = s
                .pid
                .and_then(|pid| self.procs.get(pid))
                .is_some_and(agents::is_server);
            !(server || hosts.contains(&s.key))
                || self
                    .found
                    .iter()
                    .any(|j| j.session.as_ref() == Some(&s.key))
        });
    }

    /// The program a job is about: the deepest one that is not a shell.
    fn main_of(&self, pids: &[u32]) -> Option<u32> {
        let mut best: Option<(usize, f32, u32)> = None;
        for pid in pids {
            let Some(p) = self.procs.get(*pid) else {
                continue;
            };
            if !p.alive || util::is_shell(&p.name) {
                continue;
            }
            let depth = self.procs.ancestors(*pid).len();
            let score = (depth, p.cpu, *pid);
            if best.is_none_or(|b| (score.0, score.1) > (b.0, b.1)) {
                best = Some(score);
            }
        }
        best.map(|b| b.2).or_else(|| pids.first().copied())
    }
}

/// Whether vitals itself is all that runs there: a hook or `vitals wait`.
fn only_vitals(procs: &Procs, pids: &[u32]) -> bool {
    let mut programs = pids
        .iter()
        .filter_map(|pid| procs.get(*pid))
        .filter(|p| p.alive && !util::is_shell(&p.name))
        .peekable();
    programs.peek().is_some()
        && programs.all(|p| {
            let name = p.name.to_ascii_lowercase();
            matches!(name.as_str(), "vitals" | "vitals.exe") && !tracker(p)
        })
}

fn title(description: &str, command: &str) -> String {
    if !description.trim().is_empty() {
        description.trim().to_owned()
    } else if claude::is_wrapper(command) {
        "a shell command".into()
    } else {
        util::short_command(command)
    }
}
