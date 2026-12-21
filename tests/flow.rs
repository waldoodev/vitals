//! Only temporary homes and local child processes. Never dispatch to a real AI.
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn wait_for(path: &std::path::Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "did not receive {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn claude_channel_only_forwards_the_current_session() {
    let dir = tempfile::tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    std::fs::create_dir(&sessions).unwrap();
    let id = "00000000-0000-4000-8000-0123456789ab";
    std::fs::write(
        sessions.join("17.json"),
        json!({"pid":17,"sessionId":id,"cwd":dir.path()}).to_string(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_vitals"))
        .arg("channel")
        .env("CLAUDE_PID", "17")
        .env("CLAUDE_CONFIG_DIR", dir.path())
        .env("VITALS_HOME", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input,"{}",json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}})).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    let bridge = dir.path().join(format!("channels/17-{id}"));
    wait_for(&bridge.join("online"));
    let old = json!({"at":0,"fix":true,"facts":{"pid":9,"state":"STUCK"}});
    vitals::store::write_json(&bridge.join("expired.json"), &old).unwrap();
    let fresh = json!({"at":vitals::util::now_ms(),"fix":false,"facts":{"pid":10,"state":"QUIET","percent":64,"counts":[640,1000]}});
    vitals::store::write_json(&bridge.join("test.json"), &fresh).unwrap();
    wait_for(&bridge.join("test.ack"));
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let lines = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 2);
    assert!(lines[0]["result"]["capabilities"]["experimental"]["claude/channel"].is_object());
    assert_eq!(lines[1]["method"], "notifications/claude/channel");
    let text = lines[1]["params"]["content"].as_str().unwrap();
    assert!(text.contains("64%") && text.contains("PID 10") && text.contains("Read only"));
}

#[test]
fn sample_child() {
    if std::env::var_os("VITALS_SAMPLE_CHILD").is_some() {
        eprintln!("analyzing 18/20 records");
        println!("private sample data");
        std::thread::sleep(Duration::from_millis(1200));
        std::process::exit(7)
    }
}
#[test]
fn track_preserves_pipes_and_failure_code_without_recording_text() {
    let dir = tempfile::tempdir().unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_vitals"))
        .args(["track", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "sample_child", "--nocapture"])
        .env("VITALS_SAMPLE_CHILD", "1")
        .env("VITALS_HOME", dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let path = dir.path().join(format!("progress/{}.json", child.id()));
    wait_for(&path);
    let report = std::fs::read_to_string(&path).unwrap();
    assert!(!report.contains("private") && !report.contains("analyzing"));
    assert_eq!(
        serde_json::from_str::<Value>(&report).unwrap()["percent"],
        90
    );
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert!(String::from_utf8_lossy(&output.stdout).contains("private sample data"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("18/20 records"));
    assert!(!path.exists());
}
