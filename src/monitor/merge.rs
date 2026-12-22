//! Merge a discovery pass with job history. Keys identify a run across
//! refreshes, while PIDs can move from a shell to a recorded task.
use super::{Counts, Follow, Found, Job, Limits, Monitor, Origin, State, Trouble, same_path};
use crate::claude::TaskKind;
use std::collections::{HashMap, HashSet, VecDeque};

impl Monitor {
    pub(super) fn merge(&mut self, found: Vec<Found>, now: i64) {
        let index: HashMap<_, _> = self
            .jobs
            .iter()
            .enumerate()
            .map(|(i, j)| (j.key.clone(), i))
            .collect();
        let mut seen = HashSet::with_capacity(found.len());
        let mut taken = HashSet::new();
        for f in found {
            if !seen.insert(f.key.clone()) {
                continue;
            }
            taken.extend(f.pids.iter().copied());
            if let Some(&i) = index.get(&f.key) {
                self.jobs[i].refresh(f);
            } else {
                let mut job = Job::from_found(f, &self.limits, now);
                if let Some(note) = self.notes.get(&job.key) {
                    job.recall(note);
                }
                self.jobs.push(job);
            }
        }
        let keep = self.settings.keep_ended;
        self.jobs.retain_mut(|job| {
            if !seen.contains(&job.key) && job.ended.is_none() {
                // A task can take over a shell that was initially detached.
                // Showing that transition as an exit creates a phantom failure.
                if matches!(job.origin, Origin::Command | Origin::Detached)
                    && job.root.is_some_and(|r| taken.contains(&r))
                {
                    return false;
                }
                if !self.unsure.contains(&job.key) {
                    job.ended = Some(now);
                    job.exit_code = job
                        .main_pid
                        .iter()
                        .chain(job.root.iter())
                        .find_map(|&pid| self.exits.take(pid))
                        .or(job.exit_code);
                    job.pids.clear();
                    job.believed_running = false;
                }
            }
            let Some(ended) = job.ended else {
                return true;
            };
            let age = now - ended;
            match job.origin {
                Origin::Command => age < keep.min(60),
                _ => age < keep || seen.contains(&job.key) && job.ghost_since.is_some(),
            }
        });
        let keys: HashSet<_> = self.jobs.iter().map(|job| job.key.as_str()).collect();
        self.alerted.retain(|key, _| keys.contains(key.as_str()));
        self.dismissed.retain(|key| keys.contains(key.as_str()));
        self.watch_exits();
    }

    fn watch_exits(&mut self) {
        let mut keep = HashSet::new();
        for job in self.jobs.iter().filter(|job| job.ended.is_none()) {
            for &pid in job.main_pid.iter().chain(job.root.iter()) {
                if keep.insert(pid) {
                    self.exits.watch(pid);
                }
            }
        }
        self.exits.keep_only(&keep);
    }
}

impl Job {
    fn refresh(&mut self, f: Found) {
        self.session = f.session;
        self.agent = f.agent;
        self.origin = f.origin;
        if !f.command.is_empty() {
            self.command = f.command;
        }
        self.pids = f.pids;
        self.main_pid = f.main_pid.or(self.main_pid);
        self.root = f.root.or(self.root);
        self.believed_running = f.believed_running;
        self.believed_at = f.believed_at;
        self.orphan = f.orphan;
        self.ghost_since = f.ghost_since;
        self.agent_done = f.agent_done;
        self.by_agent = f.by_agent;
        if !f.title.is_empty() {
            self.title = f.title;
        }
        // A subagent can be resumed, and end again. Only its agent knows.
        let subagent = matches!(
            self.origin,
            Origin::Task {
                kind: TaskKind::Agent,
                ..
            }
        );
        if subagent && self.ended != f.ended {
            self.ended = None;
            self.end_note = None;
            self.exit_code = None;
            self.final_read = false;
        }
        if f.ended.is_some() {
            // The program may exit before the agent reports the outcome.
            self.ended = self.ended.or(f.ended);
            if self.end_note.as_deref().is_none_or(|s| s == "ended") && f.end_note.is_some() {
                self.end_note = f.end_note;
            }
            self.exit_code = self.exit_code.or(f.exit_code);
        } else if self.ended.is_some() && !self.pids.is_empty() && f.ghost_since.is_none() {
            self.ended = None;
            self.end_note = None;
            self.exit_code = None;
            self.final_read = false;
        }
        // Source indices are stored with each line and progress reading.
        // Appending keeps those indices stable when a task gains a new log.
        if let Some(out) = f.output
            && !self.outputs.iter().any(|o| same_path(&o.path, &out))
        {
            self.outputs.push(Follow::new(out));
        }
        if let Some(t) = f.transcript
            && !self.outputs.iter().any(|o| same_path(&o.path, &t))
        {
            self.outputs.push(Follow::transcript(t));
        }
    }

    pub(super) fn from_found(f: Found, limits: &Limits, now: i64) -> Self {
        let mut outputs = Vec::new();
        if let Some(t) = f.transcript {
            outputs.push(Follow::transcript(t));
        }
        if let Some(out) = f.output {
            outputs.push(Follow::new(out));
        }
        let limit = limits.for_job(&f.key, &f.command, &f.title).cloned();
        Self {
            key: f.key,
            session: f.session,
            agent: f.agent,
            origin: f.origin,
            title: f.title,
            command: f.command,
            root: f.root,
            pids: f.pids,
            main_pid: f.main_pid,
            started: f.started,
            ended: f.ended,
            exit_code: f.exit_code,
            end_note: f.end_note,
            believed_running: f.believed_running,
            believed_at: f.believed_at,
            by_agent: f.by_agent,
            outputs,
            lines: VecDeque::new(),
            seconds: VecDeque::new(),
            minutes: VecDeque::new(),
            totals: Counts::default(),
            progress: None,
            counters: Default::default(),
            earlier_trouble: Trouble::NONE,
            final_read: false,
            last_output: None,
            last_life: None,
            watched: now,
            sign: None,
            worked_since: None,
            meter: Default::default(),
            recalled: None,
            loop_seen: None,
            longest_gap: 0,
            interval: None,
            next_check: None,
            first_seen: now,
            state: State::New,
            why: "just found: watching it for a few seconds".into(),
            cpu: 0.0,
            memory: 0,
            io: 0,
            conns: Vec::new(),
            limit,
            orphan: f.orphan,
            ghost_since: f.ghost_since,
            stopped_by_limit: false,
            stopped_by_you: false,
            listens: Vec::new(),
            agent_done: f.agent_done,
            shells_left: 0,
            prompt: None,
            looping: None,
            sleeping: None,
            pauses: Default::default(),
            rested_at: None,
            known_pids: HashSet::new(),
            spawns: VecDeque::new(),
            commands: HashSet::new(),
            new_commands: VecDeque::new(),
        }
    }
}
