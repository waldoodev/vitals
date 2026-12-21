"""Run Vitals' Codex routing test with a disposable app server and local model."""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
WINDOWS = os.name == "nt"
FLAGS = subprocess.CREATE_NO_WINDOW if WINDOWS else 0
TEST = "codex::tests::isolated_server"


@contextmanager
def disposable_home():
    scratch = ROOT / "target"
    scratch.mkdir(exist_ok=True)
    home = tempfile.TemporaryDirectory(dir=scratch, prefix="vitals-")
    try:
        yield Path(home.name)
    finally:
        # A Windows helper can briefly hold the directory after the server exits.
        deadline = time.monotonic() + 8
        while True:
            try:
                home.cleanup()
                break
            except PermissionError:
                if not WINDOWS or time.monotonic() >= deadline:
                    raise
                time.sleep(0.2)


def build_test_binary():
    result = subprocess.check_output(
        ["cargo", "test", "--lib", "--locked", "--no-run", "--message-format=json"],
        cwd=ROOT,
    )
    for line in result.splitlines():
        item = json.loads(line)
        if item.get("executable") and item["target"]["name"] == "vitals":
            return item["executable"]
    raise RuntimeError("Cargo did not produce the Vitals library test binary")


def environment(home, codex):
    # Build a fresh environment. Never pass the calling agent's keys or session IDs.
    keep = {
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "SYSTEMDRIVE",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
    }
    env = {k: v for k, v in os.environ.items() if k.upper() in keep}
    paths = [codex.parent]
    if WINDOWS:
        paths.append(Path(env["SYSTEMROOT"]) / "System32")
    else:
        paths.extend([Path("/usr/bin"), Path("/bin")])
        node = shutil.which("node")
        if node:
            paths.append(Path(node).parent)
    env["PATH"] = os.pathsep.join(map(str, paths))
    for name in (
        "CODEX_HOME",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
    ):
        env[name] = str(home)
    (home / "temp").mkdir()
    env["TEMP"] = env["TMP"] = env["TMPDIR"] = str(home / "temp")
    env["HTTP_PROXY"] = env["HTTPS_PROXY"] = env["ALL_PROXY"] = "http://127.0.0.1:1"
    env["NO_PROXY"] = "127.0.0.1,localhost"
    return env


def model_handler(received, done):
    class Model(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 <= size <= 8 * 1024 * 1024:
                self.send_error(413)
                return
            self.rfile.read(size)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(
                b'event: response.created\ndata: {"type":"response.created",'
                b'"response":{"id":"local-test","status":"in_progress"}}\n\n'
            )
            self.wfile.flush()
            received.set()
            # Keep the first turn open while the test sends the second ping.
            done.wait(30)

    return Model


def exercise(home, codex, binary, port):
    env = environment(home, codex)
    sock = home / "app-server-control" / "app-server-control.sock"
    (home / "vitals-isolated-test").touch()
    (home / "config.toml").write_text(
        f"""model_provider = "localtest"
model = "test"
check_for_update_on_startup = false
cli_auth_credentials_store = "file"
[analytics]
enabled = false
[model_providers.localtest]
name = "localtest"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
requires_openai_auth = false
""",
        encoding="utf-8",
    )
    with subprocess.Popen(
        [codex, "app-server", "--listen", "unix://" + sock.as_posix()],
        cwd=home,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        creationflags=FLAGS,
    ) as app:
        try:
            deadline = time.monotonic() + 15
            while not sock.exists():
                if app.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("The isolated Codex socket did not open")
                time.sleep(0.05)
            result = subprocess.run(
                [binary, "--exact", TEST, "--ignored", "--nocapture"],
                env=env,
                cwd=home,
                capture_output=True,
                timeout=30,
                stdin=subprocess.DEVNULL,
                creationflags=FLAGS,
            )
            print((result.stdout + result.stderr).decode(errors="replace").strip())
            result.check_returncode()
        finally:
            if app.poll() is None:
                app.terminate()


def main():
    executable = shutil.which("codex.exe" if WINDOWS else "codex")
    if not executable:
        raise SystemExit("Install the Codex CLI to run this optional test.")
    binary = build_test_binary()
    received, done = threading.Event(), threading.Event()
    handler = model_handler(received, done)
    with disposable_home() as home:
        with ThreadingHTTPServer(("127.0.0.1", 0), handler) as model:
            threading.Thread(target=model.serve_forever, daemon=True).start()
            try:
                exercise(home, Path(executable).absolute(), binary, model.server_port)
                if not received.is_set():
                    raise RuntimeError("The test did not reach the local model")
            finally:
                done.set()
                model.shutdown()


if __name__ == "__main__":
    main()
