use super::pauses::{is_sleep, sleep_seconds};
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

/// Claude Code starts a hook in the same second as the command it belongs
/// to, or right after it. Seen on 2026-12-22: vitals listed its own hook as
/// a job, under the name of another command.
#[test]
fn a_hook_is_not_named_after_the_command_beside_it() {
    use crate::procs::fake;
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    let command = |id: &str, second: i64, text: &str, about: &str| {
        let input = json!({"command": text, "description": about});
        let tool = json!({"type":"tool_use","id":id,"name":"Bash","input":input});
        json!({"type":"assistant","timestamp":format!("2026-01-01T00:00:{second}.000Z"),
            "message":{"content":[tool]}})
        .to_string()
    };
    let result = |id: &str, second: i64| {
        let result = json!({"type":"tool_result","tool_use_id":id,"content":"ok"});
        json!({"type":"user","timestamp":format!("2026-01-01T00:00:{second}.000Z"),
            "message":{"content":[result]},"toolUseResult":{"stdout":"ok"}})
        .to_string()
    };
    let lines = [
        command("one", 10, "cargo build --release", "Build it"),
        command("two", 40, "Get-Content notes.txt", "Read the notes"),
        command("three", 41, "ls", "List the files"),
        result("three", 42),
    ];
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    // Newer versions hand the command over on stdin or in a variable.
    let wrapper = r#"bash.exe -c "read -r __claude_line; eval \"$__claude_line\"""#;
    let hidden = r#"cmd.exe /q /d /s /c ""C:\WINDOWS\chcp.com" 65001 >nul & powershell.exe -Command "$__claudeCodeScript = 1"""#;
    let hook = r#""C:\Program Files\Git\bin\bash.exe" -c "\"C:/Users/me/.local/bin/vitals.exe\" hook claude-code""#;
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now),
        fake(80, Some(77), "bash.exe", wrapper, now + 10),
        fake(81, Some(80), "cargo.exe", "cargo build --release", now + 10),
        fake(90, Some(77), "bash.exe", hook, now + 11),
        fake(91, Some(90), "bash.exe", hook, now + 11),
        fake(
            92,
            Some(91),
            "vitals.exe",
            "C:\\Users\\me\\.local\\bin\\vitals.exe hook claude-code",
            now + 11,
        ),
        fake(
            95,
            Some(77),
            "bash.exe",
            "bash.exe -c \"python tidy_up.py\"",
            now + 41,
        ),
        fake(96, Some(95), "python.exe", "python tidy_up.py", now + 41),
        fake(97, Some(77), "cmd.exe", hidden, now + 41),
    ]);
    let title = |jobs: &[Found], pid| {
        jobs.iter()
            .find(|j| j.root == Some(pid))
            .map(|j| j.title.clone())
    };
    let jobs = m.discover(now + 80);
    assert_eq!(title(&jobs, 80).as_deref(), Some("Build it"));
    assert_eq!(title(&jobs, 90), None, "vitals itself");
    assert_eq!(title(&jobs, 95).as_deref(), Some("python tidy_up.py"));
    // This one hides what it runs. Only one command waits for its result.
    assert_eq!(title(&jobs, 97).as_deref(), Some("Read the notes"));
    m.settings.show_helpers = true;
    let jobs = m.discover(now + 80);
    assert_eq!(title(&jobs, 90).as_deref(), Some("vitals hook claude-code"));
}

/// `cp a b && vitals watch` once called the task it ran in a ghost.
#[test]
fn vitals_does_not_call_its_own_task_a_ghost() {
    use crate::procs::fake;
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    let at = "2026-01-01T00:00:10.000Z";
    let mut lines = String::new();
    for (id, text) in [
        ("own", "cp a.exe b.exe && vitals watch --only batch"),
        ("gone", "python batch.py"),
    ] {
        let input = json!({"command": text, "run_in_background": true});
        let tool = json!({"type":"tool_use","id":id,"name":"Bash","input":input});
        let result = json!({"type":"tool_result","tool_use_id":id,"content":"started"});
        for record in [
            json!({"type":"assistant","timestamp":at,"message":{"content":[tool]}}),
            json!({"type":"user","timestamp":at,"message":{"content":[result]},
                "toolUseResult":{"backgroundTaskId":id}}),
        ] {
            lines += &format!("{record}\n");
        }
    }
    std::fs::write(&path, lines).unwrap();
    let wrapper = r#"bash.exe -c "read -r __claude_line; eval \"$__claude_line\"""#;
    let programs = vec![
        fake(77, None, "claude", "claude", now),
        fake(80, Some(77), "bash.exe", wrapper, now + 10),
        fake(
            81,
            Some(80),
            "vitals.exe",
            "vitals.exe watch --only batch",
            now + 10,
        ),
    ];
    let keys = |jobs: &[Found]| {
        let mut keys: Vec<_> = (jobs.iter())
            .map(|j| (j.key.clone(), j.ghost_since.is_some()))
            .collect();
        keys.sort();
        keys
    };
    // As that watch sees it.
    m.procs = Procs::from_list(programs.clone()).i_am(81);
    let jobs = m.discover(now + 80);
    assert_eq!(keys(&jobs), [("task:gone".to_string(), true)]);
    // To anyone else it is a job.
    m.procs = Procs::from_list(programs);
    let jobs = m.discover(now + 80);
    assert_eq!(
        keys(&jobs),
        [
            ("task:gone".to_string(), true),
            ("task:own".to_string(), false)
        ]
    );
}

/// What a transcript says of a command, and of its result if it is a task.
fn command_lines(
    id: &str,
    second: i64,
    command: &str,
    about: &str,
    output: Option<&Path>,
) -> String {
    use serde_json::json;
    let at = format!("2026-01-01T00:00:{second:02}.000Z");
    let input = json!({"command": command, "description": about,
        "run_in_background": output.is_some()});
    let tool = json!({"type":"tool_use","id":id,"name":"Bash","input":input});
    let mut lines = format!(
        "{}\n",
        json!({"type":"assistant","timestamp":at,"message":{"content":[tool]}})
    );
    if let Some(output) = output {
        let result = json!({"type":"tool_result","tool_use_id":id,"content":"started"});
        let task = json!({"backgroundTaskId":id,"backgroundOutputPath":output});
        lines += &format!(
            "{}\n",
            json!({"type":"user","timestamp":at,"message":{"content":[result]},
                "toolUseResult":task})
        );
    }
    lines
}

/// A shell Claude Code started before it had a command for it.
const READY_SHELL: &str = r#"bash.exe -c "read -r -d '' __claude_bytes && read -r __claude_line; eval \"$__claude_line\"""#;

/// Such a shell ends after some seconds if no command comes. Vitals listed
/// one after the other, each as a job of its own.
#[test]
fn a_shell_that_waits_for_a_command_is_no_job() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    let running = |program: Option<crate::procs::Proc>| {
        let mut all = vec![
            fake(77, None, "claude", "claude", now - 100),
            fake(80, Some(77), "bash.exe", READY_SHELL, now),
            fake(81, Some(80), "bash.exe", READY_SHELL, now),
        ];
        all.extend(program);
        Procs::from_list(all)
    };
    std::fs::write(&path, "{}\n").unwrap();
    m.procs = running(None);
    assert!(m.discover(now + 8).is_empty());
    // It gets one after all, twelve seconds after it started.
    let lines = command_lines("load", 12, "./load.sh", "Load the pages", None);
    std::fs::write(&path, format!("{{}}\n{lines}")).unwrap();
    let python = fake(90, Some(81), "python.exe", "python pages.py", now + 12);
    m.procs = running(Some(python));
    let jobs = m.discover(now + 16);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].title, "Load the pages");
    // Between two programs it is still the same job.
    m.merge(jobs, now + 16);
    m.procs = running(None);
    assert_eq!(m.discover(now + 17).len(), 1);
}

/// Its shell does not say which task it runs. The file it writes to does,
/// and no look has read that before the second one.
#[test]
fn a_task_is_no_ghost_before_its_files_were_looked_at() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    let output = dir.path().join("pages.output");
    let lines = command_lines("pages", 10, "./load.sh", "Load the pages", Some(&output));
    std::fs::write(&path, lines).unwrap();
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now - 100),
        fake(80, Some(77), "bash.exe", READY_SHELL, now),
        fake(81, Some(80), "python.exe", "python -", now + 10),
    ]);
    m.ticks = 1;
    assert!(m.discover(now + 50).is_empty());
    // So that the next look knows what they write.
    assert_eq!(m.unlisted, [80, 81]);
    m.ticks = 2;
    m.open.insert(81, vec![output]);
    let jobs = m.discover(now + 51);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].key, "task:pages");
    assert_eq!(jobs[0].pids, [80, 81]);
    assert_eq!(jobs[0].ghost_since, None);
}

/// An agent that stops a task writes that down a moment after the programs
/// have gone. In between Vitals called the task a ghost and raised an alert.
#[test]
fn a_task_whose_programs_have_just_gone_is_no_ghost_yet() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    let output = dir.path().join("walk.output");
    let lines = command_lines("walk", 10, "python walk.py", "Walk", Some(&output));
    std::fs::write(&path, lines).unwrap();
    let shell = "bash.exe -c \"source /c/me/.claude/shell-snapshots/a.sh && { eval 'python walk.py' < /dev/null; }\"";
    let mut list = vec![
        fake(77, None, "claude", "claude", now - 100),
        fake(80, Some(77), "bash.exe", shell, now + 10),
        fake(81, Some(80), "python.exe", "python walk.py", now + 10),
    ];
    m.procs = Procs::from_list(list.clone());
    m.ticks = 2;
    let found = m.discover(now + 100);
    assert_eq!(found[0].pids, [80, 81]);
    m.merge(found, now + 100);
    for gone in &mut list[1..] {
        gone.alive = false;
        gone.ended_at = Some(now + 101);
    }
    m.procs = Procs::from_list(list);
    for (second, ghost) in [(101, false), (110, false), (111, true)] {
        let found = m.discover(now + second);
        let seen = found.iter().any(|j| j.ghost_since.is_some());
        assert_eq!(seen, ghost, "at {second}");
        m.merge(found, now + second);
        assert_eq!(m.jobs[0].ended, None);
    }
}

#[test]
fn why_not_names_the_reason() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, _) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now - 100),
        fake(78, Some(77), "uv.exe", "uv run weather.py", now - 90),
        fake(79, Some(78), "python.exe", "python weather.py", now - 90),
        fake(80, Some(77), "bash.exe", READY_SHELL, now),
        fake(90, None, "python.exe", "python my_own.py", now - 50),
    ]);
    assert!(m.discover(now).is_empty());
    for (pid, reason) in [
        (77, "an AI agent itself"),
        (79, "one of its tool servers"),
        (80, "keeps ready"),
        (90, "no AI agent started it"),
    ] {
        assert!(m.why_not(pid).contains(reason), "{pid}: {}", m.why_not(pid));
    }
}

/// Many people build tool servers with their agents. "mcp" anywhere in the
/// command hid the job as if it were one of the agent's own servers, and its
/// task was called a ghost.
#[test]
fn a_command_about_a_tool_server_is_a_job_like_any_other() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    let command = "python -m pytest tests/test_mcp.py";
    let shell = format!(
        "bash.exe -c \"source /c/me/.claude/shell-snapshots/a.sh && {{ eval '{command}' < /dev/null; }}\""
    );
    let output = dir.path().join("tests.output");
    let mut lines = command_lines("tests", 10, command, "Test the server", Some(&output));
    lines += &command_lines(
        "build",
        11,
        "python build_mcp.py &",
        "Build the server",
        None,
    );
    std::fs::write(&path, lines).unwrap();
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now - 100),
        fake(
            78,
            Some(77),
            "node.exe",
            "node C:/npm/files-mcp/dist/index.js",
            now - 90,
        ),
        fake(80, Some(77), "bash.exe", &shell, now + 10),
        fake(81, Some(80), "python.exe", command, now + 10),
        // Its shell has ended.
        fake(90, Some(89), "python.exe", "python build_mcp.py", now + 11),
    ]);
    m.ticks = 2;
    let jobs = m.discover(now + 50);
    let seen: Vec<_> = jobs
        .iter()
        .map(|j| (j.title.as_str(), j.pids.as_slice(), j.ghost_since))
        .collect();
    assert_eq!(
        seen,
        [
            ("Test the server", [80, 81].as_slice(), None),
            ("Build the server", [90].as_slice(), None)
        ]
    );
}

/// Its shell stands in Git Bash's own list, and that is read every few
/// seconds. Vitals once said DIED about a command the agent was waiting for.
#[test]
fn a_program_that_just_started_is_not_taken_for_detached_work() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let (mut m, path) = claude_fixture(dir.path());
    let now = 1_767_225_600;
    let command = "python find_pages.py --all | head";
    let lines = command_lines("find", 10, command, "Find the pages", None);
    std::fs::write(&path, lines).unwrap();
    m.procs = Procs::from_list(vec![
        fake(77, None, "claude", "claude", now - 100),
        fake(
            90,
            Some(81),
            "python.exe",
            "python find_pages.py --all",
            now + 10,
        ),
    ]);
    assert!(m.discover(now + 13).is_empty());
    let jobs = m.discover(now + 20);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].origin, Origin::Detached);
    assert_eq!(jobs[0].title, "Find the pages");
}

/// `cd x && python job.py &` leaves a copy of Claude Code's shell around the
/// job. Vitals called it "a shell command", and nobody could tell that it
/// belonged to the task that had just ended.
#[test]
fn a_job_left_running_is_known_by_the_command_it_came_from() {
    use crate::agents::Mark;
    use crate::procs::fake;
    let now = 1_767_225_600;
    let command = "cd /d/pages && python -u fetch_pages.py > pages.log 2>&1 &";
    let shows = format!(
        "bash.exe -c \"source /c/me/.claude/shell-snapshots/a.sh && {{ eval '{command}' < /dev/null; }}\""
    );
    for shell in [shows.as_str(), READY_SHELL] {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, path) = claude_fixture(dir.path());
        let mut around = fake(90, Some(81), "bash.exe", shell, now + 10);
        around.mark = Some(Mark {
            agent: "claude-code",
            agent_pid: Some(77),
            thread: None,
        });
        m.procs = Procs::from_list(vec![
            fake(77, None, "claude", "claude", now - 100),
            around,
            fake(91, Some(90), "bash.exe", shell, now + 10),
            fake(
                92,
                Some(91),
                "python.exe",
                "C:/Python/python.exe -u fetch_pages.py",
                now + 10,
            ),
        ]);
        // Without a word in the transcript it goes by what runs.
        let jobs = m.discover(now + 30);
        assert_eq!(jobs.len(), 1);
        assert!(
            jobs[0].title.starts_with("python -u fetch_pages.py"),
            "{}",
            jobs[0].title
        );
        let lines = command_lines("fetch", 10, command, "Fetch the pages", None);
        std::fs::write(&path, lines).unwrap();
        let jobs = m.discover(now + 31);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Detached);
        assert_eq!(jobs[0].title, "Fetch the pages");
        assert_eq!(jobs[0].command, command);
        assert_eq!(jobs[0].pids, [90, 91, 92]);
    }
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
    j.progress = crate::progress::Progress::from_counts(64, 100, util::now(), 0);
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

/// Codex keeps a server and its updater running without any window.
#[test]
fn an_agents_server_is_listed_only_while_something_runs_under_it() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().unwrap();
    let mut m = test_monitor(dir.path());
    let codex = vec![
        fake(11, None, "codex.exe", "codex.exe --yolo", 10),
        fake(
            12,
            None,
            "codex.exe",
            "codex.exe app-server --listen unix:// --managed-daemon",
            10,
        ),
        fake(
            13,
            None,
            "codex.exe",
            "codex.exe app-server daemon pid-update-loop",
            10,
        ),
    ];
    m.procs = Procs::from_list(codex.clone());
    assert!(m.discover(100).is_empty());
    let pids: Vec<_> = m.sessions.iter().map(|s| s.pid).collect();
    assert_eq!(pids, [Some(11)]);
    let mut all = codex;
    all.push(fake(20, Some(12), "python", "python batch.py", 50));
    m.procs = Procs::from_list(all);
    let jobs = m.discover(100);
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].session.as_deref(), Some("codex:12"));
    let pids: Vec<_> = m.sessions.iter().map(|s| s.pid).collect();
    assert_eq!(pids, [Some(11), Some(12)]);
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
    let mut j = Job::from_found(f, &Limits::default(), now - 100);
    // Somebody watched it from the start.
    j.watched = j.started;
    j
}

fn line(text: &str) -> OutLine {
    let kind = classify(text);
    OutLine {
        at: 0,
        kind,
        trouble: Trouble::of(kind),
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
    assert!(is_vitals(r#""C:\Program Files\my tools\vitals.exe" list"#));
    assert!(is_vitals(
        "timeout 600 vitals wait 'fetch; load' | tail -5; date"
    ));
    // It runs something of its own too.
    assert!(!is_vitals("python train.py && vitals status train"));
    assert!(!is_vitals("vitals wait fetch && ./deploy.sh"));
    assert!(!is_vitals("vitals track -- python train.py"));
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

#[test]
fn a_resumed_subagent_is_running_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.path().to_path_buf();
    let mut m = Monitor::new(settings);
    let now = 1_000_000;
    let agent = |ended: Option<i64>, note: &str| {
        let id = "a7581374f85f3709c".to_string();
        let kind = TaskKind::Agent;
        let mut f = found("task:a7", Origin::Task { id, kind }, vec![], now);
        f.ended = ended;
        f.end_note = ended.map(|_| note.to_string());
        f
    };
    m.merge(vec![agent(Some(now), "killed")], now);
    assert_eq!(m.jobs[0].ended, Some(now));
    m.merge(vec![agent(None, "")], now + 70);
    assert_eq!(m.jobs[0].ended, None);
    assert_eq!(m.jobs[0].end_note, None);
    m.merge(vec![agent(Some(now + 90), "completed")], now + 91);
    assert_eq!(m.jobs[0].ended, Some(now + 90));
    assert_eq!(m.jobs[0].end_note.as_deref(), Some("completed"));
}

/// The shell of `python job.py &` ends at once. That is not the end of the
/// job, for `vitals wait` as little as for the hook.
#[test]
fn a_command_goes_on_as_the_job_it_left_running() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.path().to_path_buf();
    let mut m = Monitor::new(settings);
    let now = 1_000_000;
    let ended_task = |command: &str| {
        let id = "b1".to_string();
        let kind = TaskKind::Shell;
        let mut f = found("task:b1", Origin::Task { id, kind }, vec![], now);
        f.command = command.into();
        f.believed_running = false;
        f.ended = Some(now);
        f
    };
    let on_its_own = |started: i64| {
        let mut f = found("pid:60:1", Origin::Detached, vec![60], now);
        f.command = "python job.py  >log 2>&1 &".into();
        f.started = started;
        f
    };
    let command = "python job.py >log 2>&1 &";
    m.merge(vec![ended_task(command)], now);
    let goes_on = |m: &Monitor, now: i64| match m.goes_on(&m.jobs[0], now) {
        GoesOn::No => "no".to_string(),
        GoesOn::Maybe => "maybe".into(),
        GoesOn::As(next) => next.key.clone(),
    };
    // It is only listed after a while. Until then nobody knows.
    assert_eq!(goes_on(&m, now + 1), "maybe");
    assert_eq!(goes_on(&m, now + 30), "no");
    m.jobs.push(Job::from_found(
        on_its_own(now - 4),
        &Limits::default(),
        now,
    ));
    assert_eq!(goes_on(&m, now + 11), "pid:60:1");
    // The same command started again later is another job.
    m.jobs[1].started = now + 60;
    assert_eq!(goes_on(&m, now + 90), "no");
    // Nothing is left of a plain command: no reason to wait.
    m.jobs.clear();
    m.merge(vec![ended_task("python job.py")], now);
    assert_eq!(goes_on(&m, now + 1), "no");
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
    // Windows' `timeout` only waits. The other one gives a job a limit.
    let sleeps = |cmd: &str| is_sleep(&crate::procs::fake(1, None, "timeout.exe", cmd, 0));
    assert!(sleeps("timeout /t 5 /nobreak"));
    assert!(!sleeps("timeout 900 python job.py"));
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
            long: true,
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

/// Seen on 2026-12-19: subagents wrote nothing for 11 and 16 minutes while a
/// job they had started was running, and then went on.
#[test]
fn a_subagent_that_waits_for_its_own_job_is_not_stuck() {
    let now = 100_000;
    let agent = |id: &str, by: Option<&str>| {
        let mut a = job(now);
        a.key = format!("task:{id}");
        a.origin = Origin::Task {
            id: id.into(),
            kind: TaskKind::Agent,
        };
        a.by_agent = by.map(str::to_string);
        a.pids.clear();
        a.last_life = Some(now - 1000);
        a.state = verdict(&a, now, 600).0;
        assert_eq!(a.state, State::Stuck);
        a
    };
    let work = |state: State, by: &str| {
        let mut w = job(now);
        w.key = "task:work".into();
        w.title = "Build the index".into();
        w.by_agent = Some(by.into());
        w.state = state;
        w
    };
    // A subagent of the subagent can be the one that waits for the job.
    let mut jobs = vec![
        agent("a1", None),
        agent("a2", Some("a1")),
        work(State::Busy, "a2"),
    ];
    subagents_wait_for_work(&mut jobs);
    assert_eq!(jobs[0].state, State::Quiet, "{}", jobs[0].why);
    assert_eq!(jobs[1].state, State::Quiet, "{}", jobs[1].why);
    assert!(jobs[1].why.contains("Build the index"), "{}", jobs[1].why);
    // Its job hangs, is a server, or belongs to another subagent: no reason.
    for (state, by) in [
        (State::Stuck, "a1"),
        (State::Serving, "a1"),
        (State::Busy, "a9"),
    ] {
        let mut jobs = vec![agent("a1", None), work(state, by)];
        subagents_wait_for_work(&mut jobs);
        assert_eq!(jobs[0].state, State::Stuck);
    }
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
        long: false,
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
        remote: "203.0.113.7:443".into(),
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

/// `vitals list` looks for a second. A file last written two hours ago does
/// not show that its program did nothing since.
#[test]
fn a_silence_nobody_watched_is_not_called_stuck() {
    let now = 100000;
    let mut j = job(now);
    j.last_life = Some(now - 7200);
    j.last_output = j.last_life;
    j.outputs.push(Follow::new("job.log".into()));
    j.watched = now - 1;
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Quiet, "{why}");
    assert_eq!(
        why,
        "no output for 2h 00m. One short look cannot tell if it works. Called stuck after 10m 00s with no sign of life."
    );
    j.watched = now - 10;
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Quiet, "{why}");
    assert_eq!(
        why,
        "no output for 2h 00m. No sign of life in the 10s it was watched. Called stuck after 10m 00s of that."
    );
    let (state, why) = verdict(&j, now + 600, 600);
    assert_eq!(state, State::Stuck, "{why}");
    assert_eq!(
        why,
        "no output for 2h 10m, and no processor or disk in the 10m 10s it was watched."
    );
    // A single look at a job that works says so.
    j.cpu = 40.0;
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Busy, "{why}");
    assert_eq!(why, "working without printing: processor 40%.");
}

/// A program and what it has used in its whole life.
fn worker(cpu_time: u64, io_total: u64) -> crate::procs::Proc {
    let mut p = crate::procs::fake(1, None, "python", "python job.py", 1000);
    p.cpu_time = cpu_time;
    p.io_total = io_total;
    p
}

/// A monitor that keeps its notes in `dir` and has one job, found at `now`.
fn watching(dir: &std::path::Path, now: i64) -> Monitor {
    let mut settings = Settings::standard();
    settings.claude_dir = None;
    settings.data_dir = dir.to_path_buf();
    let mut monitor = Monitor::new(settings);
    let mut j = job(now);
    j.first_seen = now;
    j.watched = now;
    if let Some(note) = monitor.notes.get(&j.key) {
        j.recall(note);
    }
    monitor.jobs.push(j);
    monitor
}

fn look(monitor: &mut Monitor, now: i64, program: crate::procs::Proc) -> (State, String) {
    monitor.procs = Procs::from_list(vec![program]);
    monitor.measure(now);
    verdict(&monitor.jobs[0], now, 600)
}

/// 0.3% of a core: a script that asks a web service every other second and
/// prints nothing. No single look shows it doing much.
#[test]
fn small_steady_work_is_life() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching(dir.path(), start);
    let mut used = 5_000;
    for at in (start..start + 3600).step_by(5) {
        used += 15;
        let (state, why) = look(&mut monitor, at, worker(used, 0));
        assert_ne!(state, State::Stuck, "after {} s: {why}", at - start);
    }
    let last = start + 3595;
    assert!(monitor.jobs[0].last_life.unwrap() > last - 60);
    let (state, why) = look(&mut monitor, last + 1, worker(used, 0));
    assert_eq!(state, State::Busy);
    assert_eq!(why, "working without printing: a little at a time.");
    // Then it hangs.
    let mut stuck_after = None;
    for at in (last + 5..last + 1200).step_by(5) {
        let (state, why) = look(&mut monitor, at, worker(used, 0));
        if state == State::Stuck {
            assert_eq!(why, "no processor, no disk, no growing files for 10m 00s.");
            stuck_after = Some(at - last);
            break;
        }
    }
    let stuck_after = stuck_after.expect("a job that hangs is seen");
    assert!((560..=605).contains(&stuck_after), "{stuck_after}");
}

/// A hung `node` still uses about 0.1 ms every second. That never adds up
/// to a sign of life, however long it goes on.
#[test]
fn a_program_that_only_ticks_over_is_stuck_and_stays_stuck() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching(dir.path(), start);
    for second in 0..4 * 3600 {
        let (state, why) = look(
            &mut monitor,
            start + second,
            worker(900 + second as u64 / 9, second as u64 * 2),
        );
        if second > 605 {
            assert_eq!(state, State::Stuck, "after {second} s: {why}");
        }
    }
    assert_eq!(monitor.jobs[0].longest_gap, 0);
}

#[test]
fn the_reason_a_job_is_busy_is_the_one_seen() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching(dir.path(), start);
    look(&mut monitor, start, worker(500, 0));
    // A burst counts at once.
    let (state, why) = look(&mut monitor, start + 5, worker(560, 0));
    assert_eq!(state, State::Busy);
    assert_eq!(why, "working without printing: a little at a time.");
    let (state, why) = look(&mut monitor, start + 10, worker(560, 70_000));
    assert_eq!(state, State::Busy);
    assert_eq!(why, "working without printing: reading and writing files.");
}

/// Two short looks some minutes apart: `vitals list`, and again.
#[test]
fn a_second_look_goes_on_from_the_first() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let first = |used| {
        let mut monitor = watching(dir.path(), start);
        look(&mut monitor, start - 1, worker(used, 0));
        let (state, _) = look(&mut monitor, start, worker(used, 0));
        assert_eq!(state, State::New, "nothing is known yet");
        monitor.jobs[0].settle();
        signs::save(dir.path(), &monitor.jobs, start).expect("notes");
    };
    first(700);
    // Nothing moved in eleven minutes.
    let mut monitor = watching(dir.path(), start + 660);
    let (state, why) = look(&mut monitor, start + 660, worker(702, 0));
    assert_eq!(state, State::Stuck, "{why}");
    // It has done something since.
    let mut monitor = watching(dir.path(), start + 660);
    let (state, why) = look(&mut monitor, start + 660, worker(2_000, 0));
    assert_eq!(state, State::Quiet, "{why}");
    assert_eq!(
        why,
        "no output visible, but it has done something since the last look 11m 00s ago."
    );
    // Too long ago to say.
    let mut monitor = watching(dir.path(), start + 7200);
    let (state, why) = look(&mut monitor, start + 7200, worker(702, 0));
    assert_eq!(state, State::Quiet, "{why}");
    // A program that was running then but not noted: nobody knows when it
    // did its work.
    let mut other = worker(90_000, 0);
    other.start = 5_000;
    let mut monitor = watching(dir.path(), start + 660);
    let (state, why) = look(&mut monitor, start + 660, other.clone());
    assert_eq!(state, State::Stuck, "{why}");
    // One started since then is news.
    other.start = start + 300;
    let mut monitor = watching(dir.path(), start + 660);
    let (state, why) = look(&mut monitor, start + 660, other);
    assert_eq!(state, State::Quiet, "{why}");
    assert!(why.contains("has done something since"), "{why}");
}

/// The window and the hook watch the same jobs, each with its own clock.
#[test]
fn two_that_watch_know_more_together() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut window = watching(dir.path(), start);
    let mut hook = watching(dir.path(), start + 400);
    look(&mut window, start, worker(100, 0));
    look(&mut window, start + 1, worker(200, 0));
    for at in (start + 400..start + 500).step_by(5) {
        look(&mut window, at, worker(200, 0));
        look(&mut hook, at, worker(200, 0));
    }
    signs::save(dir.path(), &window.jobs, start + 495).expect("notes");
    signs::save(dir.path(), &hook.jobs, start + 495).expect("notes");
    let mut third = watching(dir.path(), start + 602);
    let (state, why) = look(&mut third, start + 602, worker(200, 0));
    assert_eq!(state, State::Stuck, "{why}");
    assert_eq!(third.jobs[0].last_life, Some(start + 1));
}

#[test]
fn notes_of_ended_jobs_are_thrown_away() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching(dir.path(), start);
    look(&mut monitor, start, worker(100, 0));
    signs::save(dir.path(), &monitor.jobs, start).expect("notes");
    assert_eq!(signs::load(dir.path()).len(), 1);
    monitor.jobs[0].ended = Some(start + 5);
    signs::save(dir.path(), &monitor.jobs, start + 5).expect("notes");
    assert!(signs::load(dir.path()).is_empty());
}

/// Before the first look, nobody can say how long a job has been quiet. So
/// that is no habit that would give it more time later.
#[test]
fn a_silence_nobody_watched_is_no_habit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching(dir.path(), start);
    monitor.jobs[0].last_output = Some(start - 7200);
    for at in start..start + 20 {
        look(&mut monitor, at, worker(100, 0));
    }
    assert_eq!(monitor.jobs[0].last_life, Some(start - 7200));
    look(&mut monitor, start + 20, worker(900, 0));
    assert_eq!(monitor.jobs[0].last_life, Some(start + 20));
    assert_eq!(monitor.jobs[0].longest_gap, 0);
}

#[test]
fn a_sleeping_computer_is_no_silence() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching(dir.path(), start);
    for at in start..start + 300 {
        monitor.mind_the_gap(at);
        look(&mut monitor, at, worker(100, 0));
    }
    // Eight hours later the lid is opened.
    let awake = start + 300 + 8 * 3600;
    monitor.mind_the_gap(awake);
    let (state, why) = look(&mut monitor, awake, worker(100, 0));
    assert_eq!(state, State::Quiet, "{why}");
    for at in awake + 1..awake + 290 {
        monitor.mind_the_gap(at);
        let (state, why) = look(&mut monitor, at, worker(100, 0));
        assert_eq!(state, State::Quiet, "{why}");
    }
    let (state, why) = look(&mut monitor, awake + 305, worker(100, 0));
    assert_eq!(state, State::Stuck, "{why}");
}

fn look_at(monitor: &mut Monitor, now: i64, programs: Vec<crate::procs::Proc>) -> (State, String) {
    monitor.jobs[0].pids = programs.iter().map(|p| p.pid).collect();
    monitor.procs = Procs::from_list(programs);
    monitor.measure(now);
    verdict(&monitor.jobs[0], now, 600)
}

/// `while ...; do sleep <pause>; done`, as Git Bash runs it: each time round
/// costs the shell about 4 ms and 2 KB.
fn wait_loop(start: i64, now: i64, pause: i64) -> Vec<crate::procs::Proc> {
    use crate::procs::fake;
    let rounds = (now - start) / pause;
    let mut shell = fake(1, None, "bash.exe", "bash wait.sh", start);
    shell.cpu_time = 30 + rounds as u64 * 4;
    shell.io_total = 9_000 + rounds as u64 * 1_920;
    let mut sleep = fake(
        1000 + rounds as u32,
        Some(1),
        "sleep.exe",
        &format!("sleep {pause}"),
        start + rounds * pause,
    );
    sleep.cpu_time = 15;
    sleep.io_total = 3_000;
    vec![shell, sleep]
}

/// A job that starts now, watched from its first second.
fn watching_a_start(dir: &std::path::Path, now: i64) -> Monitor {
    let mut monitor = watching(dir, now);
    monitor.jobs[0].started = now;
    monitor
}

/// However long its pauses, going round costs a loop's shell a little. That
/// is no sign of life.
#[test]
fn a_wait_loop_never_looks_busy() {
    let start = 1_000_000;
    for (pause, stuck_at, text) in [
        (5, 600, "`sleep 5` again and again (25 times in"),
        (30, 600, "`sleep 30` again and again (5 times in"),
        (60, 600, "`sleep 60` again and again (seen 11 times)"),
        (900, 2700, "`sleep 900` again and again (seen 4 times)"),
    ] {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut monitor = watching_a_start(dir.path(), start);
        let mut stuck = None;
        for now in (start..start + 3600).step_by(5) {
            let (state, why) = look_at(&mut monitor, now, wait_loop(start, now, pause));
            assert_ne!(state, State::Busy, "sleep {pause}, {} s", now - start);
            if state == State::Stuck {
                stuck = Some((now - start, why));
                break;
            }
        }
        let (at, why) = stuck.expect("a loop that waits for nothing is seen");
        assert_eq!(at, stuck_at, "sleep {pause}: {why}");
        assert!(why.contains(text), "{why}");
    }
}

/// `while true; do ./check.sh; sleep 1800; done` prints what it saw, then
/// rests. That is a pause every time, not only the first time.
#[test]
fn a_job_that_reports_before_each_pause_sleeps_on_purpose() {
    let start = 1_000_000;
    let dir = tempfile::tempdir().expect("temp dir");
    let mut monitor = watching_a_start(dir.path(), start);
    for now in (start..start + 9000).step_by(5) {
        // The check takes a while and says nothing until it is done.
        monitor.jobs[0].last_output = Some(now - (now - start) % 1800);
        let (state, why) = look_at(&mut monitor, now, wait_loop(start, now, 1800));
        if state != State::New {
            assert_eq!(state, State::Quiet, "{} s: {why}", now - start);
            assert!(why.starts_with("sleeps on purpose"), "{why}");
        }
    }
    // It no longer reports: now it is a loop.
    monitor.jobs[0].last_output = Some(start + 7200);
    let quiet = (start + 9000..start + 20_000).step_by(5).find(|&now| {
        let (state, _) = look_at(&mut monitor, now, wait_loop(start, now, 1800));
        state == State::Stuck
    });
    assert!(quiet.is_some());
}

/// `vitals list`, and again eleven minutes later. A loop went round and may
/// have done anything meanwhile, so that was no silence. The same `sleep`
/// still running is one, and a pause.
#[test]
fn single_looks_do_not_judge_what_they_did_not_see() {
    let start = 1_000_000;
    let dir = tempfile::tempdir().expect("temp dir");
    let look = |now: i64, pause: i64| {
        let mut monitor = watching(dir.path(), now);
        monitor.jobs[0].started = start - 5000;
        look_at(&mut monitor, now, wait_loop(start - 5000, now, pause));
        monitor.jobs[0].settle();
        signs::save(dir.path(), &monitor.jobs, now).expect("notes");
        verdict(&monitor.jobs[0], now, 600)
    };
    for pause in [5, 60, 300] {
        look(start, pause);
        for later in [660, 1320] {
            let (state, why) = look(start + later, pause);
            assert_eq!(state, State::Quiet, "sleep {pause}: {why}");
            let since = "it has done something since the last look 11m 00s ago";
            assert!(why.contains(since), "sleep {pause}: {why}");
        }
        let _ = std::fs::remove_file(dir.path().join("seen.json"));
    }
    look(start, 86_400);
    let (state, why) = look(start + 660, 86_400);
    assert_eq!(state, State::Quiet, "{why}");
    assert!(why.starts_with("sleeps on purpose"), "{why}");
}

/// `for id in ...; do curl example.com/$id; sleep 5; done` prints nothing
/// and hardly uses the processor, but it gets on. Few looks see a `curl`.
#[test]
fn a_loop_that_works_through_a_list_is_no_wait_loop() {
    let start = 1_000_000;
    let run = |address: &dyn Fn(i64) -> String| {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut monitor = watching_a_start(dir.path(), start);
        (start..start + 3600).step_by(5).find(|&now| {
            let mut programs = wait_loop(start, now, 5);
            if now % 75 == 0 {
                let command = format!("curl -s {}", address(now));
                let mut curl =
                    crate::procs::fake(5000 + now as u32, Some(1), "curl.exe", &command, now);
                curl.cpu_time = 15;
                programs.push(curl);
            }
            look_at(&mut monitor, now, programs).0 == State::Stuck
        })
    };
    assert_eq!(run(&|now| format!("https://example.com/{now}")), None);
    // The same address again and again is waiting.
    let stuck = run(&|_| "http://localhost:3000".into()).expect("a wait loop");
    assert!((600..=720).contains(&(stuck - start)), "{}", stuck - start);
}

/// `python job.py & while kill -0 $!; do sleep 5; done`: what counts is the
/// program it waits for.
#[test]
fn a_loop_that_waits_for_its_own_worker_is_judged_by_the_worker() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching_a_start(dir.path(), start);
    let with_worker = |now: i64, used: u64| {
        let mut programs = wait_loop(start, now, 5);
        let mut worker = crate::procs::fake(2, Some(1), "python.exe", "python job.py", start);
        worker.cpu_time = used;
        programs.insert(1, worker);
        programs
    };
    let mut used = 400;
    for now in (start..start + 3600).step_by(5) {
        used += 15;
        let (state, why) = look_at(&mut monitor, now, with_worker(now, used));
        assert_ne!(state, State::Stuck, "after {} s: {why}", now - start);
    }
    // Now the worker hangs, and the loop goes on.
    let last = start + 3595;
    let stuck = (last + 5..last + 1200).step_by(5).find_map(|now| {
        let (state, why) = look_at(&mut monitor, now, with_worker(now, used));
        (state == State::Stuck).then_some((now - last, why))
    });
    let (after, why) = stuck.expect("a worker that hangs is seen");
    assert!((560..=605).contains(&after), "{after}");
    assert!(why.starts_with("no processor, no disk"), "{why}");
}

/// `(sleep 1800; kill $$) & python job.py`: a time limit, not a pause.
#[test]
fn a_sleep_beside_a_worker_is_no_pause() {
    use crate::procs::fake;
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let sleep = || fake(2, Some(1), "sleep", "sleep 1800", start);
    let shell = || fake(1, None, "bash", "bash run.sh", start);
    let mut monitor = watching_a_start(dir.path(), start);
    let worker = fake(3, Some(1), "python", "python job.py", start);
    look_at(&mut monitor, start + 5, vec![shell(), sleep(), worker]);
    assert_eq!(monitor.jobs[0].sleeping, None);
    // Alone, or with only the end of a pipe beside it, it is one. So it is
    // for the program that started it.
    for (beside, parent) in [
        (fake(3, None, "tail", "tail -n 20", start), Some(1)),
        (fake(3, Some(1), "node", "node wait.js", start), Some(3)),
    ] {
        let mut monitor = watching_a_start(dir.path(), start);
        let sleep = fake(2, parent, "sleep", "sleep 1800", start);
        look_at(&mut monitor, start + 5, vec![shell(), sleep, beside]);
        assert!(monitor.jobs[0].sleeping.is_some());
    }
}

/// A wait loop takes two minutes to recognise. The next look need not wait
/// for it again.
#[test]
fn a_loop_another_look_saw_is_known_at_once() {
    let dir = tempfile::tempdir().expect("temp dir");
    let start = 1_000_000;
    let mut monitor = watching(dir.path(), start);
    let round = |monitor: &mut Monitor, now: i64| {
        let pid = 100 + (now / 5) as u32;
        let shell = crate::procs::fake(1, None, "bash", "bash waitloop.sh", start - 5000);
        let sleep = crate::procs::fake(pid, Some(1), "sleep", "sleep 5", now - now % 5);
        monitor.jobs[0].pids = vec![1, pid];
        monitor.procs = Procs::from_list(vec![shell, sleep]);
        monitor.measure(now);
    };
    for at in start..start + 200 {
        round(&mut monitor, at);
    }
    signs::save(dir.path(), &monitor.jobs, start + 199).expect("notes");
    let mut next = watching(dir.path(), start + 230);
    round(&mut next, start + 230);
    let looping = next.jobs[0].looping.clone().expect("the loop is known");
    assert_eq!(looping.what(), "`sleep 5`");
    // Between two of them nothing shows what it repeats.
    let unnamed = next.jobs[0].noted_loop(start + 230, None);
    assert_eq!(unnamed.expect("a loop").what(), "the same command");
    // An hour later it may have moved on.
    let mut next = watching(dir.path(), start + 3700);
    round(&mut next, start + 3700);
    assert!(next.jobs[0].looping.is_none());
}

/// A subagent has no program of its own: its transcript is all there is.
#[test]
fn a_silent_subagent_is_judged_by_its_transcript() {
    let now = 100_000;
    let mut j = job(now);
    j.pids.clear();
    j.outputs.push(Follow::transcript("agent.jsonl".into()));
    j.last_output = Some(now - 720);
    j.last_life = Some(now - 720);
    j.watched = now - 5;
    let (state, why) = verdict(&j, now, 600);
    assert_eq!(state, State::Stuck, "{why}");
    assert_eq!(why, "nothing new in its transcript for 12m 00s.");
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

/// "56 ok, 7 timeouts" may be the summary of last week's run. When the next
/// line says nine, they keep coming.
#[test]
fn one_line_that_sums_up_is_no_alert_until_it_goes_on() {
    let now = 100_000;
    let mut j = job(now);
    j.last_life = Some(now);
    j.last_output = Some(now);
    let mut say = |timeouts: u32| {
        let trouble = Trouble {
            timeouts,
            ..Trouble::NONE
        };
        j.lines.push_back(OutLine {
            at: now,
            trouble,
            ..line("56 ok, 7 timeouts")
        });
        j.seconds.push_back(Second {
            at: now,
            lines: 1,
            timeouts,
            ..Second::default()
        });
        verdict(&j, now, 600).0
    };
    assert_eq!(say(7), State::Live);
    assert_eq!(say(2), State::Timeouts);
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
