use super::measure::sleep_seconds;
use super::*;
use crate::agents;
use crate::classify::classify;

fn test_monitor(dir: &Path) -> Monitor {
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.to_owned();
    let mut m = Monitor::new(settings);
    m.procs = Procs::from_list(Vec::new());
    m
}

#[test]
fn a_reused_agent_pid_cannot_claim_detached_work() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    for (name, start) in [("codex", 10), ("claude", 150)] {
        let mut worker = fake(5, None, "python", "python batch.py", 100);
        worker.mark = agents::mark_of(&["CLAUDECODE=1", "CLAUDE_PID=4"]);
        m.procs = Procs::from_list(vec![fake(4, None, name, name, start), worker]);
        let jobs = m.discover(200);
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0].orphan);
        assert!(jobs[0].session.is_none());
    }
}

fn claude_fixture(dir: &Path) -> (Monitor, PathBuf) {
    use serde_json::json;
    let mut m = test_monitor(dir);
    m.settings.claude_dir = Some(dir.into());
    std::fs::create_dir(dir.join("sessions")).unwrap();
    std::fs::write(
        dir.join("sessions/77.json"),
        json!({"pid":77,"sessionId":"chat","cwd":"demo"}).to_string(),
    )
    .unwrap();
    let project = dir.join("projects/demo");
    std::fs::create_dir_all(&project).unwrap();
    let path = project.join("chat.jsonl");
    (m, path)
}

#[test]
fn claude_tasks_keep_their_own_workers_across_repeated_scans() {
    use crate::procs::fake;
    use serde_json::json;
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let mut file = std::fs::File::create(&path).unwrap();
    let now = 1_767_225_600; // 2026-01-01 00:00:00 UTC
    // Both commands are identical. The older task has the higher PID.
    for (id, second) in [("early", 10), ("late", 20)] {
        let at = format!("2026-01-01T00:00:{second}.000Z");
        let input = json!({"command":"python batch.py","run_in_background":true});
        let tool = json!({"type":"tool_use","id":id,"name":"Bash","input":input});
        let result = json!({"type":"tool_result","tool_use_id":id,"content":"started"});
        writeln!(
            file,
            "{}",
            json!({"type":"assistant","timestamp":at,"message":{"content":[tool]}})
        )
        .unwrap();
        writeln!(
            file,
            "{}",
            json!({"type":"user","timestamp":at,"message":{"content":[result]},
            "toolUseResult":{"backgroundTaskId":id,"backgroundOutputPath":format!("{id}.output")}})
        )
        .unwrap();
    }
    let shell = "bash -c \"eval 'python batch.py'\"";
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now),
        fake(80, Some(77), "bash", shell, now + 20),
        fake(90, Some(77), "bash", shell, now + 10),
    ]);
    for at in [now + 80, now + 81] {
        let jobs = m.discover(at);
        assert_eq!(jobs.len(), 2);
        for (task, pid) in [("task:early", 90), ("task:late", 80)] {
            let j = jobs.iter().find(|j| j.key == task).unwrap();
            assert_eq!(j.root, Some(pid));
            assert_eq!(j.session.as_deref(), Some("claude:77"));
        }
    }
    // A rewritten transcript cannot contribute old commands or stale ghosts.
    std::fs::write(&path, "{}\n").unwrap();
    m.procs = Procs::from_list(vec![fake(77, None, "claude", "claude", now)]);
    assert!(m.discover(now + 90).is_empty());
    assert_eq!(m.transcripts.len(), 1);
    m.procs = Procs::from_list(Vec::new());
    assert!(m.discover(now + 91).is_empty());
    assert!(m.transcripts.is_empty());
}

fn claude_output_fixture(dir: &Path, pid: u32) -> Monitor {
    use serde_json::json;
    let (mut m, path) = claude_fixture(dir);
    let out = dir.join("worker.output");
    let record = json!({
        "type": "attachment",
        "timestamp": "2026-01-01T00:00:10.000Z",
        "attachment": {
            "type": "task_status",
            "taskId": "batch",
            "taskType": "local_bash",
            "description": "Analyze",
            "status": "running",
            "outputFilePath": out
        }
    });
    std::fs::write(path, format!("{record}\n")).unwrap();
    m.open.insert(pid, vec![out]);
    m
}

#[test]
fn a_living_worker_holding_the_output_beats_a_ghost_warning() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = claude_output_fixture(dir.path(), 80);
    let now = 1_767_225_600;
    let mut launcher = fake(79, Some(77), "bash", "bash launch.sh", now + 10);
    launcher.alive = false;
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now),
        launcher,
        fake(80, Some(79), "python", "python batch.py", now + 11),
    ]);
    let jobs = m.discover(now + 80);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].key, "task:batch");
    assert_eq!(jobs[0].pids, [80]);
    assert_eq!(jobs[0].ghost_since, None);
}

#[test]
fn a_shared_output_cannot_move_a_worker_to_another_agent() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = claude_output_fixture(dir.path(), 80);
    let now = 1_767_225_600;
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now),
        fake(78, None, "codex", "codex", now),
        fake(80, Some(78), "python", "python batch.py", now + 11),
    ]);
    let jobs = m.discover(now + 80);
    let worker = jobs.iter().find(|job| job.pids.contains(&80)).unwrap();
    assert_eq!(worker.agent, "codex");
    assert_eq!(jobs.iter().filter(|j| j.pids.contains(&80)).count(), 1);
}

#[test]
fn a_reappearing_worker_clears_its_old_exit_and_preserves_log_indices() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let mut task = found("test", Origin::Child, vec![79], 100);
    let output = dir.path().join("first.log");
    task.output = Some(output.clone());
    m.merge(vec![task], 100);
    m.merge(Vec::new(), 101);
    m.jobs[0].exit_code = Some(1);
    m.jobs[0].final_read = true;
    let mut resumed = found("test", Origin::Child, vec![79], 100);
    resumed.transcript = Some(dir.path().join("second.log"));
    m.merge(vec![resumed], 102);
    let j = &m.jobs[0];
    assert_eq!(j.exit_code, None);
    assert_eq!(j.ended, None);
    assert!(!j.final_read);
    assert_eq!(j.outputs.len(), 2);
    assert_eq!(j.outputs[0].path, output);
    assert!(j.outputs[1].transcript);
}

#[test]
fn reused_pids_cannot_inherit_cached_observations() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    for pid in [77, 78, 79] {
        m.sampled.insert(pid, 10);
        m.open.insert(pid, vec![dir.path().join("old.log")]);
        m.conns.insert(pid, Vec::new());
        m.listening.insert(pid, vec![8000]);
    }
    m.procs = Procs::from_list(vec![
        fake(77, None, "python", "python original.py", 10),
        fake(78, None, "python", "python unrelated.py", 80),
    ]);
    m.expire_samples();
    for pid in [77, 78, 79] {
        assert_eq!(m.sampled.contains_key(&pid), pid == 77);
        assert_eq!(m.open.contains_key(&pid), pid == 77);
        assert_eq!(m.conns.contains_key(&pid), pid == 77);
        assert_eq!(m.listening.contains_key(&pid), pid == 77);
    }
}

#[test]
fn zero_history_keeps_live_jobs_and_forgets_expired_alerts() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    m.settings.keep_ended = 0;
    m.merge(vec![found("job", Origin::Child, vec![84], 100)], 100);
    assert_eq!(m.jobs.len(), 1);
    m.dismissed.insert("job".into());
    m.alerted.insert("job".into(), State::Ghost);
    m.merge(Vec::new(), 101);
    assert!(m.jobs.is_empty() && m.dismissed.is_empty() && m.alerted.is_empty());
}

#[test]
fn automatic_alerts_only_share_structured_facts() {
    let mut j = job(100);
    j.title = "PRIVATE title".into();
    j.command = "PRIVATE command".into();
    j.lines.push_back(line("PRIVATE output"));
    j.prompt = Some("PRIVATE question".into());
    j.why = "PRIVATE reason".into();
    j.state = State::Asking;
    crate::progress::Progress::observe(&mut j.progress, "processed 64/100", util::now(), 0);
    let alert = crate::setup::wake_text("task-1", &j);
    assert!(
        alert.contains("task-1 PID 1 (ASKING) at 64% (64/100)"),
        "{alert}"
    );
    assert!(alert.contains("Read only"));
    assert!(!alert.contains("PRIVATE"));
    assert!(!alert.contains("--yes"));
    assert!(!crate::setup::wake_text("id\nPRIVATE", &j).contains("PRIVATE"));
}

#[test]
fn rolling_timeout_windows_do_not_overlap_at_a_minute_boundary() {
    let now = 1200;
    let mut j = job(now);
    j.first_seen = now - 900;
    j.last_life = Some(now);
    // Two errors at 16:05 and 16:06 belong to both the detailed history
    // and the minute starting at 16:00. They count once each.
    for at in 601..=now {
        let count = u32::from(matches!(at, 845 | 965 | 966));
        j.seconds.push_back(Second {
            at,
            timeouts: count,
            ..Second::default()
        });
        if j.seconds.len() > KEEP_SECONDS {
            j.seconds.pop_front();
        }
    }
    for (at, timeouts) in [(840, 1), (960, 2)] {
        j.minutes.push_back(Minute {
            at,
            timeouts,
            ..Minute::default()
        });
    }
    assert_eq!(recent(&j, 900).timeouts, 3);
    assert_eq!(recent(&j, 300).timeouts, 2);
    assert_eq!(recent_between(&j, 600, 300).timeouts, 1);
    assert_ne!(verdict(&j, now, 600).0, State::Timeouts);
}

#[test]
fn an_idle_partial_line_cannot_override_new_progress() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let now = util::now();
    let active = dir.path().join("batch.log");
    let quiet = dir.path().join("old.log");
    let mut writer = std::fs::File::create(&active).unwrap();
    std::fs::write(&quiet, "progress: 10%").unwrap();
    let mut j = job(now);
    j.outputs = vec![Follow::new(active), Follow::new(quiet)];
    m.jobs.push(j);
    m.measure(now);
    assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 10);
    writeln!(writer, "processed 64/100").unwrap();
    m.measure(now + 1);
    m.measure(now + 2);
    let p = m.jobs[0].progress.as_ref().unwrap();
    assert_eq!((p.percent, p.changed_at), (64, now + 1));
    m.jobs[0].ended = Some(now + 3);
    m.measure(now + 3);
    assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 64);
}

#[test]
fn a_nested_agent_owns_its_workers_exclusively() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    m.procs = Procs::from_list(vec![
        fake(11, None, "codex", "codex", 10),
        fake(12, Some(11), "bash", "bash launch.sh", 11),
        fake(13, Some(12), "gemini", "gemini", 12),
        fake(14, Some(13), "python", "python batch.py", 13),
        fake(15, Some(12), "node", "node report.js", 14),
    ]);
    let jobs = m.discover(100);
    let owners = |pid| {
        jobs.iter()
            .filter(|j| j.pids.contains(&pid))
            .map(|j| j.agent.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(owners(14), ["gemini"]);
    assert_eq!(owners(15), ["codex"]);
    assert!(owners(13).is_empty());
}

#[test]
fn an_exited_launcher_does_not_hide_a_running_worker() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let mut shell = fake(12, Some(11), "bash", "bash launch.sh", 11);
    shell.alive = false;
    m.procs = Procs::from_list(vec![
        fake(11, None, "codex", "codex", 10),
        shell,
        fake(13, Some(12), "python", "python batch.py", 12),
    ]);
    let jobs = m.discover(100);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].agent, "codex");
    assert_eq!(jobs[0].pids, [13]);
}

#[test]
fn only_a_fresh_declaration_can_postpone_a_warning() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let now = util::now();
    let path = dir.path().join("poll.log");
    let mut out = std::fs::File::create(&path).unwrap();
    writeln!(out, "next check in 12 hours").unwrap();
    let mut j = job(now);
    j.outputs.push(Follow::new(path));
    m.jobs.push(j);
    m.measure(now);
    assert_eq!(m.jobs[0].next_check, None);
    writeln!(out, "next check in 1 hour").unwrap();
    m.measure(now + 1);
    assert_eq!(m.jobs[0].next_check, Some(now + 3601));
    assert_eq!(verdict(&m.jobs[0], now + 1800, 600).0, State::Quiet);
    assert_eq!(verdict(&m.jobs[0], now + 3901, 600).0, State::Stuck);
    writeln!(out, "processed 74/200").unwrap();
    m.measure(now + 3902);
    assert_eq!(m.jobs[0].next_check, None);
    assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 37);
}

#[test]
fn terminal_errors_count_even_after_scrolling_or_exit() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let t = util::now();
    let path = dir.path().join("batch.log");
    let mut out = std::fs::File::create(&path).unwrap();
    writeln!(out, "Starting batch").unwrap();
    let mut j = job(t);
    j.outputs.push(Follow::new(path));
    m.jobs.push(j);
    m.measure(t);
    writeln!(
        out,
        "curl: (28) Connection timed out\n{}",
        "item saved\n".repeat(3200)
    )
    .unwrap();
    writeln!(out, "6,400 of 10,000 rows").unwrap();
    m.measure(t + 2);
    assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 64);
    write!(out, "curl: (28) Connection timed out").unwrap();
    let j = &mut m.jobs[0];
    j.ended = Some(t + 3);
    j.exit_code = Some(0);
    m.measure(t + 3);
    m.measure(t + 4);
    let (state, why) = verdict(&m.jobs[0], t + 4, 600);
    assert_eq!(state, State::Flawed);
    assert!(why.contains("2 timeouts"), "{why}");
}

#[test]
fn codex_log_is_not_a_job_log() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "daemon.stderr.log",
        ".codex/diagnostics.log",
        "analysis.log",
    ] {
        let p = dir.path().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "hello").unwrap();
        assert_eq!(worth_following(&p), name == "analysis.log");
    }
}

#[test]
fn two_threads_in_one_working_directory_stay_separate() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let now = 1_000_000;
    let mut ps = vec![fake(50, None, "codex", "codex", now - 180)];
    for (pid, n) in [(51, 1), (52, 2), (53, 1)] {
        let mut p = fake(pid, Some(50), "python", "python batch.py", now - 120);
        p.cwd = Some(dir.path().into());
        p.mark = agents::mark_of(&[format!(
            "CODEX_THREAD_ID=12345678-9abc-4567-8123-45678901234{n}"
        )]);
        ps.push(p);
    }
    m.procs = Procs::from_list(ps);
    let jobs = m.discover(now);
    assert_eq!(jobs.len(), 3);
    assert_eq!(m.sessions.len(), 2);
    let owner = |pid| {
        jobs.iter()
            .find(|j| j.root == Some(pid))
            .unwrap()
            .session
            .clone()
    };
    assert_eq!(owner(51), owner(53));
    assert_ne!(owner(51), owner(52));
}

#[test]
fn a_tracked_terminal_job_gets_its_own_progress() {
    use crate::procs::fake;
    assert!(!tracker(&fake(2, None, "vitals", "vitals wait track", 0)));
    assert!(tracker(&fake(
        2,
        None,
        "vitals.exe",
        r#""C:\My Tools\vitals.exe" track -- python batch.py"#,
        0
    )));
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let now = util::now();
    let p = fake(
        413,
        None,
        "vitals",
        "vitals track -- python batch.py",
        now - 20,
    );
    m.procs = Procs::from_list(vec![p]);
    let jobs = m.discover(now);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].agent, "terminal");
    let mut j = job(now);
    j.pids = vec![413];
    m.jobs.push(j);
    crate::store::write_json(
        &dir.path().join("progress/413.json"),
        &crate::progress::Progress::from_counts(4, 5, now, 0),
    )
    .unwrap();
    m.measure(now);
    assert_eq!(m.jobs[0].progress.as_ref().unwrap().percent, 80);
    crate::store::write_json(
        &dir.path().join("progress/413.json"),
        &None::<crate::progress::Progress>,
    )
    .unwrap();
    m.measure(now + 1);
    assert!(m.jobs[0].progress.is_none());
}

/// Malwarebytes keeps its log open in every PowerShell: on this computer
/// it was the only "output" vitals found for an Antigravity job.
#[test]
fn a_virus_scanner_log_is_not_a_jobs_output() {
    let dir = tempfile::tempdir().expect("temp dir");
    let scanner = dir
        .path()
        .join("AppData/Local/Malwarebytes/Logs/MBAMSI.alt18.log");
    let own = dir.path().join("work/run.log");
    for file in [&scanner, &own] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "x").unwrap();
    }
    assert!(!worth_following(&scanner));
    assert!(worth_following(&own));
}

fn job(now: i64) -> Job {
    let mut f = found("k", Origin::Detached, vec![1], now);
    f.session = None;
    f.title = "job".into();
    f.command = "python job.py".into();
    f.started = now - 50_000;
    f.believed_running = false;
    Job::from_found(f, &Limits::default(), now - 100)
}

fn line(text: &str) -> OutLine {
    OutLine {
        at: 0,
        kind: classify(text),
        text: text.into(),
        source: 0,
    }
}

fn found(key: &str, origin: Origin, pids: Vec<u32>, now: i64) -> Found {
    Found {
        key: key.into(),
        session: Some("s".into()),
        agent: "claude-code".into(),
        origin,
        title: "Run the job".into(),
        command: "bash job.sh".into(),
        root: pids.first().copied(),
        main_pid: pids.last().copied(),
        pids,
        started: now - 5,
        ended: None,
        end_note: None,
        exit_code: None,
        believed_running: true,
        believed_at: None,
        output: None,
        transcript: None,
        by_agent: None,
        orphan: false,
        ghost_since: None,
        agent_done: None,
    }
}

/// `vitals watch` prints other jobs' timeouts: that is no reason to call
/// the watch itself a job with timeouts.
#[test]
fn vitals_own_reports_are_told_apart() {
    assert!(is_vitals("vitals watch --stuck-after 2m"));
    assert!(is_vitals("cd /c/x && target/release/vitals.exe wait fetch"));
    assert!(is_vitals(r#""C:\Users\me\.local\bin\vitals.exe" list"#));
    // A project folder called vitals is not vitals.
    assert!(!is_vitals("python C:/Users/me/vitals/cases/stall.py"));
    assert!(!is_vitals("cd vitals && cargo test"));
    assert!(!is_vitals("python vitals_report.py"));
    assert!(!is_vitals("grep vitals notes.txt"));
}

/// The shell Claude Code starts a task with exits after a few seconds:
/// for a look the job runs on its own, then its task takes it over.
/// That is the same job going on, not one that ended.
#[test]
fn a_job_its_task_takes_over_has_not_ended() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.path().to_path_buf();
    let mut monitor = Monitor::new(settings);
    let now = 1_000_000;
    monitor.merge(
        vec![found("pid:50:1", Origin::Detached, vec![50, 51], now)],
        now,
    );
    let task = Origin::Task {
        id: "b1".into(),
        kind: TaskKind::Shell,
    };
    monitor.merge(vec![found("task:b1", task, vec![50, 51], now + 1)], now + 1);
    assert_eq!(
        monitor.jobs.len(),
        1,
        "{:?}",
        monitor.jobs.iter().map(|j| &j.key).collect::<Vec<_>>()
    );
    assert_eq!(monitor.jobs[0].key, "task:b1");
    assert!(monitor.jobs[0].ended.is_none());
}

/// Whatever started it, a program with an agent's mark is that agent's
/// job: here one Codex cut loose (`nohup ... &`) before it quit.
#[test]
fn a_program_with_an_agents_mark_is_its_job_however_it_started() {
    use crate::agents::Mark;
    use crate::procs::fake;
    let dir = tempfile::tempdir().expect("temp dir");
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.path().to_path_buf();
    let mut monitor = Monitor::new(settings);
    let now = 1_000_000;
    let codex = Some(Mark {
        agent: "codex",
        thread: None,
        agent_pid: None,
    });
    // Its parent (pid 9) is gone.
    let mut sync = fake(20, Some(9), "python", "python sync.py", now - 100);
    sync.mark = codex.clone();
    let mut curl = fake(21, Some(20), "curl", "curl -sS http://x", now - 2);
    curl.mark = codex.clone();
    let mut fresh = fake(30, Some(9), "python", "python new.py", now - 3);
    fresh.mark = codex.clone();
    let mut watcher = fake(
        40,
        Some(9),
        "undone",
        "undone watch --background",
        now - 9999,
    );
    watcher.mark = codex.clone();
    let plain = fake(50, Some(9), "python", "python mine.py", now - 100);
    monitor.procs = Procs::from_list(vec![sync, curl, fresh, watcher, plain]);
    let found = monitor.discover(now);
    assert_eq!(
        found.len(),
        1,
        "{:?}",
        found.iter().map(|f| &f.key).collect::<Vec<_>>()
    );
    let job = &found[0];
    assert_eq!(job.agent, "codex");
    assert_eq!(job.origin, Origin::Detached);
    assert_eq!(job.title, "python sync.py");
    assert!(job.pids.contains(&21), "its own programs come with it");
    assert!(job.session.is_none() && job.orphan);
}

/// Issue #117681: a loop that only sleeps and checks, for ever. Its
/// shell keeps the processor a little busy starting `sleep`, which
/// must not count as work.
#[test]
fn a_wait_loop_is_seen_and_called_stuck() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.path().to_path_buf();
    let mut monitor = Monitor::new(settings);
    let start = 1_000_000;
    let mut j = job(start);
    j.started = start - 1000;
    j.first_seen = start;
    monitor.jobs.push(j);
    for t in 0..200 {
        let now = start + t;
        let sleep_pid = 100 + (t / 5) as u32;
        let mut shell = crate::procs::fake(1, None, "bash", "bash waitloop.sh", start - 1000);
        shell.cpu = 3.0;
        let mut sleep = crate::procs::fake(sleep_pid, Some(1), "sleep", "sleep 5", now - t % 5);
        sleep.io = 40_000;
        monitor.procs = Procs::from_list(vec![shell, sleep]);
        monitor.jobs[0].pids = vec![1, sleep_pid];
        monitor.measure(now);
    }
    let now = start + 199;
    let j = &monitor.jobs[0];
    let looping = j.looping.clone().expect("a loop is seen");
    assert_eq!(looping.command, "sleep 5");
    assert!(looping.times >= 20, "{looping:?}");
    let (state, why) = verdict(j, now, 60);
    assert_eq!(state, State::Stuck, "{why}");
    assert!(why.contains("`sleep 5` again and again"), "{why}");
    // Before it is stuck, it says it waits in a loop.
    let (state, why) = verdict(j, now, 3600);
    assert_eq!(state, State::Quiet, "{why}");
    assert!(why.starts_with("waits in a loop"), "{why}");
}

#[test]
fn a_pause_is_told_from_a_sleep_in_a_loop() {
    assert_eq!(sleep_seconds("sleep 240"), Some(240));
    assert_eq!(
        sleep_seconds(r#""C:\Program Files\Git\usr\bin\sleep.exe" 240"#),
        Some(240)
    );
    assert_eq!(sleep_seconds("/usr/bin/sleep 5m"), Some(300));
    assert_eq!(sleep_seconds("Start-Sleep -Seconds 120"), Some(120));
    assert_eq!(sleep_seconds("timeout /t 60"), Some(60));
    assert_eq!(sleep_seconds("sleep 5"), None);
    assert_eq!(sleep_seconds("python sleep.py 300"), None);
    let now = 100_000;
    let mut j = job(now);
    j.last_life = Some(now - 1200);
    j.sleeping = Some((now + 300, "sleep 1800".into()));
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Quiet, "{why}");
    assert!(why.starts_with("sleeps on purpose"), "{why}");
    // Once it should have woken up, silence counts again.
    j.sleeping = Some((now - 60, "sleep 1800".into()));
    assert_eq!(verdict(&j, now, 600).0, State::Stuck);
}

/// A watcher that waits hours for a job that works is not stuck; one
/// that waits for a job that hangs, or for nothing, is.
#[test]
fn a_wait_loop_is_stuck_only_with_nothing_alive_to_wait_for() {
    let now = 100_000;
    let wait_loop = || {
        let mut lp = job(now);
        lp.key = "task:loop".into();
        lp.session = Some("claude:1".into());
        lp.last_life = Some(now - 3600);
        lp.looping = Some(Loop {
            command: "sleep 60".into(),
            times: 3,
        });
        let (state, why) = verdict(&lp, now, 600);
        assert_eq!(state, State::Stuck, "{why}");
        lp.state = state;
        lp.why = why;
        lp
    };
    let work = |state: State, session: &str| {
        let mut w = job(now);
        w.key = "task:work".into();
        w.session = Some(session.into());
        w.title = "Rule round tr15".into();
        w.state = state;
        w
    };
    let mut jobs = vec![wait_loop(), work(State::Busy, "claude:1")];
    loops_wait_for_work(&mut jobs);
    assert_eq!(jobs[0].state, State::Quiet, "{}", jobs[0].why);
    assert!(jobs[0].why.contains("Rule round tr15"), "{}", jobs[0].why);
    // What it waits for hangs too: still stuck.
    let mut jobs = vec![wait_loop(), work(State::Stuck, "claude:1")];
    loops_wait_for_work(&mut jobs);
    assert_eq!(jobs[0].state, State::Stuck);
    // A job of another session is no reason.
    let mut jobs = vec![wait_loop(), work(State::Busy, "claude:2")];
    loops_wait_for_work(&mut jobs);
    assert_eq!(jobs[0].state, State::Stuck);
}

#[test]
fn a_shell_left_by_a_finished_subagent_is_called_out() {
    let now = 100_000;
    let mut j = job(now);
    j.last_life = Some(now);
    j.agent_done = Some(now - 21 * 3600);
    j.looping = Some(Loop {
        command: "sleep 5".into(),
        times: 24,
    });
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Left, "{why}");
    assert!(why.contains("finished 21h 00m ago"), "{why}");
    assert!(why.contains("wait loop"), "{why}");
    // Not in its first minute: the subagent may just be wrapping up.
    j.agent_done = Some(now - 20);
    assert_ne!(verdict(&j, now, 600).0, State::Left);
}

#[test]
fn a_finished_subagent_says_its_shells_still_run() {
    let now = 100_000;
    let mut j = job(now);
    j.origin = Origin::Task {
        id: "a1".into(),
        kind: TaskKind::Agent,
    };
    j.ended = Some(now - 60);
    j.end_note = Some("completed".into());
    j.shells_left = 2;
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Done, "{why}");
    assert!(why.contains("2 shells it started still run"), "{why}");
}

#[test]
fn a_job_waiting_at_a_question_is_asking() {
    let now = 100_000;
    let mut j = job(now);
    j.prompt = Some("Delete them too? [y/N]".into());
    j.last_life = Some(now - 30);
    j.last_output = Some(now - 30);
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Asking, "{why}");
    assert!(why.contains("Delete them too? [y/N]"), "{why}");
    assert!(!why.contains("--yes"), "A question needs a human decision");
    // Still working after printing it: not waiting.
    j.last_life = Some(now);
    assert_ne!(verdict(&j, now, 600).0, State::Asking);
}

#[test]
fn a_quiet_server_is_not_stuck() {
    let now = 100_000;
    let mut j = job(now);
    j.listens = vec![8000];
    j.last_life = Some(now - 5 * 3600);
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Serving, "{why}");
    assert!(why.contains("port 8000"), "{why}");
}

/// The job says "Done!" and ends with exit code 0, but half its calls
/// timed out: what an agent reading the last line misses.
#[test]
fn done_with_timeouts_on_the_way_is_not_plain_done() {
    let now = 100_000;
    let mut j = job(now);
    j.ended = Some(now - 10);
    j.exit_code = Some(0);
    for text in [
        "item 1: saved",
        "curl: (28) Connection timed out after 2001 milliseconds",
        "item 2: skipped",
        "curl: (28) Connection timed out after 2002 milliseconds",
        "item 3: skipped",
        "Done! All items processed.",
    ] {
        j.lines.push_back(line(text));
    }
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Flawed, "{why}");
    assert!(why.contains("2 timeouts on the way"), "{why}");
    assert!(why.contains("first: curl: (28)"), "{why}");
    // A clean run stays plain done.
    j.lines.clear();
    j.lines.push_back(line("Done! All items processed."));
    assert_eq!(verdict(&j, now, 600).0, State::Done);
}

#[test]
fn git_giving_up_for_want_of_a_message_is_not_plain_done() {
    let now = 100_000;
    let mut j = job(now);
    j.ended = Some(now - 10);
    j.exit_code = Some(0);
    for text in [
        "committing...",
        "Aborting commit due to empty commit message.",
        "committed",
    ] {
        j.lines.push_back(line(text));
    }
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Flawed, "{why}");
    assert!(why.contains("type an answer"), "{why}");
}

/// A job stopped on purpose is STOPPED: not done, and not a failure,
/// whatever it printed before or whatever exit code it was left with.
#[test]
fn a_job_stopped_on_purpose_is_stopped() {
    let now = 100_000;
    let mut j = job(now);
    j.ended = Some(now - 10);
    j.end_note = Some("stopped by the agent".into());
    for text in [
        "curl: (28) Connection timed out after 2001 milliseconds",
        "[killed]",
    ] {
        j.lines.push_back(line(text));
    }
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Stopped, "{why}");
    assert!(why.starts_with("stopped by the agent"), "{why}");
    assert!(why.ends_with("Up to then: 1 timeout"), "{why}");
    // Stopped by you: Claude Code then reports a failure, exit code 1.
    let mut j = job(now);
    j.ended = Some(now - 10);
    j.end_note = Some("failed".into());
    j.exit_code = Some(1);
    j.stopped_by_you = true;
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Stopped, "{why}");
    assert!(why.starts_with("stopped from vitals"), "{why}");
}

/// DONE only when it is sure: an end nobody can tell the way of is
/// ENDED, and a clean exit 0 is DONE.
#[test]
fn done_is_only_said_when_sure() {
    let now = 100_000;
    let mut j = job(now);
    j.ended = Some(now - 10);
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Ended, "{why}");
    assert!(why.contains("how it ended is not known"), "{why}");
    j.exit_code = Some(0);
    assert_eq!(verdict(&j, now, 600).0, State::Done);
    let mut j = job(now);
    j.ended = Some(now - 10);
    j.end_note = Some("completed".into());
    assert_eq!(verdict(&j, now, 600).0, State::Done);
}

/// A stop made with `vitals stop` is written down, and a window that is
/// already open reads it.
#[test]
fn a_stop_by_you_is_known_to_every_vitals() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.path().to_path_buf();
    let mut one = Monitor::new(settings.clone());
    let now = util::now();
    let mut j = job(now);
    j.key = "task:b9".into();
    j.started = now - 60;
    one.jobs.push(j);
    one.stop_job("task:b9");
    let mut other = Monitor::new(settings);
    let mut j = job(now);
    j.key = "task:b9".into();
    j.started = now - 60;
    other.jobs.push(j);
    other.read_stops();
    assert!(other.jobs[0].stopped_by_you);
}

/// A yes/no question in the background is answered by nobody, and the
/// program goes on with its default.
#[test]
fn a_question_nobody_answered_is_not_plain_done() {
    let now = 100_000;
    let mut j = job(now);
    j.ended = Some(now - 10);
    j.exit_code = Some(0);
    for text in ["found 1,204 old rows", "Delete them too? [y/N] kept them"] {
        j.lines.push_back(line(text));
    }
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Flawed, "{why}");
    assert!(why.contains("got no answer"), "{why}");
    // "Press any key" is only a pause.
    j.lines.clear();
    for text in ["build finished", "Press any key to continue . . . ", "done"] {
        j.lines.push_back(line(text));
    }
    assert_eq!(verdict(&j, now, 600).0, State::Done);
}

#[test]
fn a_failed_job_says_its_last_error_and_why() {
    let now = 100_000;
    let mut j = job(now);
    j.ended = Some(now - 10);
    j.exit_code = Some(1);
    for text in [
        "Delete them too? [y/N] Traceback (most recent call last):",
        "  File \"asks.py\", line 6, in <module>",
        "EOFError: EOF when reading a line",
    ] {
        j.lines.push_back(line(text));
    }
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Died, "{why}");
    assert!(why.contains("Last error: EOFError"), "{why}");
    assert!(why.contains("type an answer"), "{why}");
}

#[test]
fn a_job_silent_for_hours_holding_a_connection_is_stuck() {
    let now = 100_000;
    let mut j = job(now);
    j.last_life = Some(now - 13 * 3600 - 120);
    j.conns = vec![Conn {
        remote: "104.18.12.5:443".into(),
        local: false,
    }];
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Stuck);
    assert!(why.contains("13h 02m"), "{why}");
    assert!(why.contains("no timeout"), "{why}");
}

#[test]
fn a_scheduled_monitor_gets_a_bounded_quiet_window() {
    let now = 100000;
    let mut j = job(now);
    j.seen_life = true;
    j.last_life = Some(now - 1200);
    j.last_output = Some(now - 1200);
    assert_eq!(verdict(&j, now, 600).0, State::Stuck);
    j.interval = Some(3600);
    assert_eq!(verdict(&j, now, 600).0, State::Quiet);
    j.prompt = Some("Proceed? [y/N]".into());
    assert_eq!(verdict(&j, now, 600).0, State::Asking);
    j.prompt = None;
    assert_eq!(verdict(&j, now + 2700, 600).0, State::Stuck);
    j.interval = None;
    j.next_check = Some(now + 2400);
    assert_eq!(verdict(&j, now, 600).0, State::Quiet);
    assert_eq!(verdict(&j, now + 2700, 600).0, State::Stuck);
}

#[test]
fn cannot_infer_a_stall_from_an_opaque_process_age_alone() {
    let now = 100000;
    let mut j = job(now);
    j.seen_life = false;
    j.last_life = Some(now - 7200);
    j.first_seen = now - 10;
    assert_eq!(verdict(&j, now, 600).0, State::Quiet);
    assert_eq!(verdict(&j, now + 600, 600).0, State::Stuck);
}

#[test]
fn a_job_that_always_rests_long_is_given_more_time() {
    let now = 100_000;
    let mut j = job(now);
    j.longest_gap = 600;
    j.last_life = Some(now - 900);
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Quiet, "{why}");
    j.last_life = Some(now - 1900);
    assert_eq!(verdict(&j, now, 600).0, State::Stuck);
}

#[test]
fn timeouts_that_keep_coming_are_called_out() {
    let now = 100_000;
    let mut j = job(now);
    j.last_life = Some(now);
    j.last_output = Some(now);
    for i in 0..120 {
        j.seconds.push_back(Second {
            at: now - 119 + i,
            lines: 2,
            timeouts: u32::from(i % 20 == 0),
            ..Second::default()
        });
    }
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Timeouts, "{why}");
    assert!(why.starts_with("6 timeouts"), "{why}");
}

#[test]
fn a_job_over_its_limit_is_flagged() {
    let now = 100_000;
    let mut j = job(now);
    j.last_life = Some(now);
    j.last_output = Some(now);
    j.limit = Some(Rule {
        matches: "*".into(),
        seconds: 3600,
        stop: false,
    });
    assert_eq!(verdict(&j, now, 600).0, State::Over);
}

#[test]
fn a_ghost_says_what_the_agent_believes() {
    let now = 100_000;
    let mut j = job(now);
    j.ghost_since = Some(now - 21 * 3600);
    j.orphan = true;
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Ghost);
    assert!(why.starts_with("Its subagent finished"), "{why}");
    assert!(why.contains("21h 00m"), "{why}");
}
