//! Only talk to the existing local Codex daemon. Never resume or fork a
//! conversation just to deliver a ping.
use crate::monitor::Session;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use tungstenite::{Message, WebSocket};

fn home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| crate::claude::home_dir().map(|p| p.join(".codex")))
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

pub fn fallback(id: &str, cwd: Option<&Path>) -> String {
    let name = cwd
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or("Thread");
    format!(
        "{name} · {}",
        id.chars()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
    )
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(120).collect()
}

pub fn titles() -> HashMap<String, String> {
    let mut names = HashMap::new();
    let Some(path) = home().map(|h| h.join("session_index.jsonl")) else {
        return names;
    };
    let Ok(mut f) = std::fs::File::open(path) else {
        return names;
    };
    if let Ok(meta) = f.metadata() {
        let _ = f.seek(SeekFrom::Start(meta.len().saturating_sub(512 * 1024)));
    }
    for line in BufReader::new(f).lines().map_while(Result::ok) {
        let Ok(item) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let (Some(id), Some(s)) = (item["id"].as_str(), item["thread_name"].as_str())
            && valid_id(id)
            && !s.trim().is_empty()
        {
            names.insert(id.to_string(), clean(s));
        }
    }
    names
}

struct Proxy {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _lifetime: mpsc::Sender<()>,
}
impl Read for Proxy {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.output.read(buf)
    }
}
impl Write for Proxy {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.input.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.input.flush()
    }
}

type ResultOf<T> = Result<T, &'static str>;
struct Connection {
    ws: WebSocket<Proxy>,
    next: u64,
}

pub fn available() -> bool {
    home().is_some_and(|p| {
        p.join("app-server-control/app-server-control.sock")
            .exists()
    })
}
fn executable() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(if cfg!(windows) { "codex.exe" } else { "codex" }))
        .find(|p| p.is_file())
}

impl Connection {
    fn connect() -> ResultOf<Self> {
        if !available() {
            return Err("Codex shared server unavailable");
        }
        let mut cmd = Command::new(executable().ok_or("Codex CLI not found")?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .args(["app-server", "proxy"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Cannot open Codex proxy")?;
        let (tx, rx) = mpsc::channel();
        let proxy = Proxy {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            _lifetime: tx,
        };
        // Bound both the handshake and RPC reads. Only our private proxy
        // process is ever stopped, never the server or an agent.
        std::thread::spawn(move || {
            let _ = rx.recv_timeout(Duration::from_secs(8));
            let _ = child.kill();
            let _ = child.wait();
        });
        let (ws, _) = tungstenite::client("ws://localhost/", proxy)
            .map_err(|_| "Cannot reach the Codex daemon")?;
        let mut c = Self { ws, next: 1 };
        c.call("initialize",json!({"clientInfo":{"name":"vitals","title":"Vitals","version":env!("CARGO_PKG_VERSION")}}))?;
        c.write(json!({"method":"initialized"}))?;
        Ok(c)
    }
    fn write(&mut self, msg: Value) -> ResultOf<()> {
        self.ws
            .send(Message::text(msg.to_string()))
            .map_err(|_| "Codex connection closed")
    }
    fn call(&mut self, method: &str, params: Value) -> ResultOf<Value> {
        let id = self.next;
        self.next += 1;
        self.write(json!({"method":method,"params":params,"id":id}))?;
        loop {
            let msg = self.ws.read().map_err(|_| "No confirmation from Codex")?;
            if !msg.is_text() {
                continue;
            }
            let mut response: Value = serde_json::from_slice(msg.into_data().as_ref())
                .map_err(|_| "Unexpected Codex message")?;
            if response.get("method").is_some() || response["id"] != id {
                continue;
            }
            if response.get("error").is_some() {
                return Err("Codex declined the request");
            }
            return response
                .get_mut("result")
                .map(Value::take)
                .ok_or("Invalid Codex response");
        }
    }
    fn thread(&mut self, id: &str) -> ResultOf<Value> {
        if !valid_id(id) {
            return Err("Cannot verify thread ID");
        }
        let mut meta = self.call("thread/read", json!({"threadId":id,"includeTurns":false}))?;
        if meta["thread"]["id"] != id {
            return Err("Thread identity mismatch");
        }
        Ok(meta["thread"].take())
    }
}

pub fn loaded() -> ResultOf<Vec<Session>> {
    listed(None)
}

/// The interactive dashboard needs ping routing only for observed jobs.
/// A separate CLI command can still explicitly request the full catalog.
pub(crate) fn for_jobs(ids: &std::collections::HashSet<String>) -> ResultOf<Vec<Session>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    listed(Some(ids))
}

fn listed(wanted: Option<&std::collections::HashSet<String>>) -> ResultOf<Vec<Session>> {
    let mut c = Connection::connect()?;
    let mut sessions = Vec::new();
    let mut cursor = Value::Null;
    let names = titles();
    for _ in 0..8 {
        let page = c.call("thread/loaded/list", json!({"limit":100,"cursor":cursor}))?;
        let ids = page["data"]
            .as_array()
            .ok_or("Missing loaded thread list")?;
        for id in ids.iter().filter_map(Value::as_str) {
            if wanted.is_some_and(|set| !set.contains(id)) {
                continue;
            }
            let Ok(t) = c.thread(id) else { continue };
            let busy = match t["status"]["type"].as_str() {
                Some("active") => true,
                Some("idle") => false,
                _ => continue,
            };
            let cwd = t["cwd"].as_str().map(PathBuf::from);
            let title = t["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(clean)
                .or_else(|| names.get(id).cloned())
                .unwrap_or_else(|| fallback(id, cwd.as_deref()));
            sessions.push(Session {
                key: format!("codex:{id}"),
                thread: Some(id.to_string()),
                agent: "codex".into(),
                pid: None,
                title,
                cwd,
                busy: Some(busy),
                started: t["createdAt"].as_i64(),
                last_activity: t["updatedAt"].as_i64(),
            });
        }
        cursor = page["nextCursor"].clone();
        if cursor.is_null() || wanted.is_some_and(|set| sessions.len() == set.len()) {
            break;
        }
    }
    Ok(sessions)
}

fn route(id: &str, status: &Value, turn: &Value, text: &str) -> ResultOf<(&'static str, Value)> {
    if !valid_id(id) {
        return Err("Invalid thread");
    }
    let mut params =
        json!({"threadId":id,"input":[{"type":"text","text":text,"text_elements":[]}]});
    match status["type"].as_str() {
        Some("idle") => Ok(("turn/start", params)),
        Some("active") if status["activeFlags"].as_array().is_none_or(Vec::is_empty) => {
            if turn["status"] != "inProgress" || turn["id"].as_str().is_none_or(str::is_empty) {
                return Err("No verified active turn");
            }
            params["expectedTurnId"] = turn["id"].clone();
            Ok(("turn/steer", params))
        }
        _ => Err("Thread is unavailable or needs input"),
    }
}

pub fn ping(id: &str, text: &str) -> ResultOf<&'static str> {
    let mut c = Connection::connect()?;
    let t = c.thread(id)?;
    let turn = if t["status"]["type"] == "active" {
        c.call(
            "thread/turns/list",
            json!({"threadId":id,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"}),
        )?["data"][0]
            .take()
    } else {
        Value::Null
    };
    let (method, params) = route(id, &t["status"], &turn, text)?;
    let res = c
        .call(method, params)
        .map_err(|_| "Ping unconfirmed. Check the thread before retrying")?;
    match method {
        "turn/steer" if res["turnId"] == turn["id"] => {
            Ok("Codex accepted your ping in the active turn.")
        }
        "turn/start" if res["turn"]["id"].is_string() => {
            Ok("Codex accepted a new turn in this session.")
        }
        _ => Err("No confirmation. Check the thread before retrying"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a disposable server, run python tests/isolated_codex.py"]
    fn isolated_server() {
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").expect("isolated CODEX_HOME"));
        assert!(home.join("vitals-isolated-test").is_file());
        assert!(!home.join("auth.json").exists());
        assert!(
            std::fs::read_to_string(home.join("config.toml"))
                .unwrap()
                .contains("http://127.0.0.1:")
        );
        let mut c = Connection::connect().unwrap();
        let t = c
            .call(
                "thread/start",
                json!({
                    "modelProvider": "localtest",
                    "model": "test",
                    "approvalPolicy": "never",
                    "sandbox": "read-only",
                    "cwd": home,
                }),
            )
            .unwrap();
        let id = t["thread"]["id"].as_str().unwrap();
        let entries = loaded().unwrap();
        assert!(entries.iter().any(|s| s.thread.as_deref() == Some(id)));
        assert!(for_jobs(&[ID.to_owned()].into()).unwrap().is_empty());
        assert_eq!(for_jobs(&[id.to_owned()].into()).unwrap().len(), 1);
        assert!(ping(id, "Test observation").unwrap().contains("new turn"));
        // The local provider holds the stream open. Wait until the server
        // sees this exact thread as active, even on a slow test host.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while c.thread(id).unwrap()["status"]["type"] != "active" {
            assert!(std::time::Instant::now() < deadline, "turn did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ping(id, "Test follow-up").unwrap().contains("active turn"));
    }

    const ID: &str = "01234567-89ab-cdef-0123-456789abcdef";

    #[test]
    fn only_a_verified_session_and_turn_are_eligible() {
        let active = json!({"type":"active","activeFlags":[]});
        let empty = Value::Null;
        for typ in ["notLoaded", "systemError", "unknown"] {
            assert!(route(ID, &json!({"type":typ}), &empty, "check").is_err());
        }
        let turn = json!({"id":"exact-turn","status":"inProgress"});
        assert!(route("123", &active, &turn, "check").is_err());
        assert!(route(ID, &active, &empty, "check").is_err());
        assert!(
            route(
                ID,
                &json!({"type":"active","activeFlags":["waitingOnApproval"]}),
                &turn,
                "check"
            )
            .is_err()
        );
        let (method, params) = route(ID, &active, &turn, "check").unwrap();
        assert_eq!(method, "turn/steer");
        assert_eq!(params["expectedTurnId"], "exact-turn");
        assert_eq!(params["threadId"], ID);
        assert_eq!(
            route(ID, &json!({"type":"idle"}), &empty, "check")
                .unwrap()
                .0,
            "turn/start"
        );
    }
}
