use reqwest::blocking::{Client, RequestBuilder};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tempfile::TempDir;

pub(super) const BIN: &str = env!("CARGO_BIN_EXE_herdr-mcp");
pub(super) const KEY: &str = "mcp_000000000000000000000000000000000000000";
pub(super) const THREAD: &str = "01901234-5678-789a-abcd-000000000123";
pub(super) const HOST: &str = "work.example.org";
pub(super) const CLIENT: &str = "https://client.example.org/client.json";
pub(super) const CALLBACK: &str = "https://client.example.org/callback/";

pub(super) enum Mode {
    Local,
    Queue,
    Remote,
}

pub(super) struct Fixture(TempDir);
impl Fixture {
    pub(super) fn new() -> Self {
        let dir = Self(tempfile::tempdir_in("/tmp").unwrap());
        dir.write("secret", KEY);
        dir.write(
            "local-queue.secret",
            "queue_0000000000000000000000000000000000000",
        );
        dir.write(
            "remote.json",
            json!({"host":HOST,"client_id":CLIENT,"callback":CALLBACK}).to_string(),
        );
        dir
    }
    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    pub(super) fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        let p = self.path(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap()
    }
    fn script(&self, name: &str, body: &str) {
        self.write(name, format!("#!/bin/sh\nset -eu\n{body}\n"));
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(0o700)).unwrap()
    }
    pub(super) fn command(&self) -> Command {
        let mut c = Command::new(BIN);
        c.arg("--config-dir")
            .arg(self.0.path())
            .env("HOME", self.0.path())
            .env("CODEX_HOME", self.path(".codex"))
            .env("PATH", self.0.path())
            .current_dir(self.0.path())
            .stdin(Stdio::null());
        if self.path("clock").exists() {
            c.env("HERDR_TEST_CLOCK", self.path("clock"));
        }
        c
    }
    pub(super) fn launch(&self, mode: Mode, cfg: &Value) -> Api {
        let mut command = self.command();
        let (config, secret) = match mode {
            Mode::Local => ("config.json", Some("secret")),
            Mode::Queue => {
                command.arg("queue");
                ("local-threads.json", Some("local-queue.secret"))
            }
            Mode::Remote => {
                command.arg("remote");
                ("config.json", None)
            }
        };
        self.write(config, cfg.to_string());
        let mut child = command
            .args(["serve", "--port", "0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let process = Process(child);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(BufReader::new(stdout).lines().next());
        });
        let port = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .expect("startup failed")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let (host, path) = if let Some(secret) = secret {
            let key = fs::read_to_string(self.path(secret)).unwrap();
            (format!("127.0.0.1:{port}"), format!("/{}/mcp", key.trim()))
        } else {
            (HOST.to_string(), "/mcp".into())
        };
        Api {
            _process: process,
            http: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(12))
                .build()
                .unwrap(),
            base: format!("http://127.0.0.1:{port}"),
            host,
            path,
            bearer: None,
        }
    }
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) struct Api {
    _process: Process,
    http: Client,
    base: String,
    pub(super) host: String,
    pub(super) path: String,
    pub(super) bearer: Option<String>,
}
impl Api {
    pub(super) fn post(&self, path: &str) -> RequestBuilder {
        self.http
            .post(format!("{}{path}", self.base))
            .header("Host", &self.host)
    }
    pub(super) fn get(&self, path: &str) -> RequestBuilder {
        self.http
            .get(format!("{}{path}", self.base))
            .header("Host", &self.host)
    }
    pub(super) fn request(&self, path: &str, method: &str, params: Value) -> RequestBuilder {
        let mut req = self
            .post(path)
            .header("Accept", "application/json, text/event-stream")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}));
        if let Some(token) = &self.bearer {
            req = req.bearer_auth(token);
        }
        req
    }
    fn rpc(&self, method: &str, params: Value) -> Value {
        let mut response = self
            .request(&self.path, method, params)
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .unwrap();
        assert!(response.get("error").is_none(), "{response}");
        response["result"].take()
    }
    pub(super) fn initialize(&self) -> Value {
        self.rpc("initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}))
    }
    pub(super) fn definitions(&self) -> Vec<Value> {
        let Value::Array(tools) = self.rpc("tools/list", json!({}))["tools"].take() else {
            panic!("Missing tools array")
        };
        tools
    }

    pub(super) fn tools(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .definitions()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }
    fn call(&self, tool: &str, args: Value) -> Value {
        self.rpc("tools/call", json!({"name":tool,"arguments":args}))
    }
    pub(super) fn ok(&self, tool: &str, args: Value) -> Value {
        let mut r = self.call(tool, args);
        assert_ne!(r["isError"], true, "{tool} failed: {r}");
        r["structuredContent"].take()
    }
    pub(super) fn denied(&self, tool: &str, args: Value) {
        let r = self.call(tool, args);
        assert_eq!(r["isError"], true, "{tool} unexpectedly succeeded");
        assert!(r["structuredContent"].is_null());
    }
}

pub(super) fn agent(kind: &str, thread: &str) -> Value {
    json!({"terminal_id":"t1","pane_id":"p1","agent":kind,"agent_status":"idle","agent_session":{"agent":kind,"source":format!("herdr:{kind}"),"kind":"id","value":thread}})
}

impl Fixture {
    pub(super) fn listing(&self, agents: Value) {
        self.write("list", json!({"result":{"agents":agents}}).to_string())
    }
    pub(super) fn process(&self, info: Value) {
        self.write(
            "process",
            json!({"result":{"process_info":info}}).to_string(),
        )
    }
    pub(super) fn fake(&self, kind: &str) {
        self.listing(json!([agent(kind, THREAD)]));
        self.process(json!({"shell_pid":4,"foreground_process_group_id":4,"foreground_processes":[{"name":kind,"pid":4}]}));
        self.write("screen", "agent online");
        self.write("explain",json!({"agent":kind,"manifest_source":"local","state":"idle","visible_blocker":false,"visible_working":false,"visible_idle":true}).to_string());
        self.write(
            "current",
            json!({"result":{"agent":agent(kind,THREAD)}}).to_string(),
        );
        self.script(
            "herdr",
            r#"
case "$3 $4" in
 "agent list") /bin/cat list;;
 "tab get") echo '{"result":{"tab":{"tab_id":"tab-1","label":"Review"}}}';;
 "agent explain")
    if [ "${8:-}" = other ]; then echo '{}'; else /bin/cat explain; fi;;
 "agent get") /bin/cat current;;
 "pane process-info") /bin/cat process;;
 "pane read")
    if [ -e changed ]; then /bin/mv changed process; fi
    if [ -e updated ]; then /bin/mv updated list; fi
    /bin/cat screen;;
 "pane run"|"agent prompt")
    printf '%s\n' "$3" "$5" "$6" >> calls
    if [ -e fail ]; then exit 1; fi
    if [ -e wait ]; then while [ -e wait ]; do /bin/sleep 0.02; done; fi
    if [ -e reply ]; then /bin/cat reply; else echo '{"result":{}}'; fi;;
 *) exit 1;;
esac"#,
        );
    }
    #[cfg(target_os = "macos")]
    pub(super) fn claude_group(&self, pid: u32, program: &str, args: &[&str]) -> impl Drop {
        self.fake("claude");
        self.write(
            &format!(".claude/sessions/{pid}.json"),
            json!({"sessionId":THREAD,"pid":pid}).to_string(),
        );
        let mut helper = Command::new(program);
        if program == "/bin/sleep" {
            helper.arg("30");
        } else {
            helper.args(["-i", "-t", "30"]);
        }
        let child = Process(helper.spawn().unwrap());
        self.process(
            json!({"foreground_process_group_id":pid,"foreground_processes":[
                {"pid":pid,"name":"claude.exe"},
                {"pid":child.0.id(),"name":"caffeinate","argv":args}
            ]}),
        );
        child
    }
    pub(super) fn codex(&self) {
        self.script("codex", r#"printf '%s\n' "$@" >> calls"#)
    }
}

pub(super) fn manual() -> Value {
    json!({"machine":"studio","tool_prefix":"","agents":{"wiki":"t1"},"writable":["wiki"]})
}
pub(super) fn auto() -> Value {
    json!({"machine":"studio","tool_prefix":"","agents":{},"discovery":"read","session_send":["codex","claude"],"session_aliases":{"wiki":THREAD}})
}
pub(super) fn task(agent: &str, msg: &str, id: &str) -> Value {
    json!({"agent":agent,"message":msg,"request_id":id})
}
pub(super) struct Isolated {
    pub(super) d: Fixture,
    pub(super) cfg: Value,
    pane: String,
    name: String,
    server: Process,
}
impl Isolated {
    pub(super) fn new(kind: &str, binary: &str) -> Self {
        let d = Fixture::new();
        let name = format!("mcp-{}", d.0.path().file_name().unwrap().to_string_lossy());
        let real = which::which("herdr").unwrap();
        std::os::unix::fs::symlink(&real, d.path("herdr")).unwrap();
        d.script("shell", r#"exec "$TEST_PROGRAM""#);
        d.write(
            "echo.c",
            r#"#include <stdio.h>
int main(void) {
 char line[4096];int n=0;
 setbuf(stdout,NULL);puts("agent online");
 while(fgets(line,sizeof line,stdin))printf("reply %d: %s",++n,line);
}"#,
        );
        assert!(
            Command::new("cc")
                .current_dir(d.0.path())
                .args(["echo.c", "-o", binary])
                .status()
                .unwrap()
                .success()
        );
        let server = Process(
            Command::new("herdr")
                .args(["--session", &name, "server"])
                .env("HOME", d.0.path())
                .env("SHELL", d.path("shell"))
                .current_dir(d.0.path())
                .stderr(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut s = Self {
            d,
            cfg: manual(),
            name,
            server,
            pane: String::new(),
        };
        for _ in 0..100 {
            if s.cmd()
                .args(["agent", "list"])
                .output()
                .unwrap()
                .status
                .success()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let info = s.add(kind, binary);
        s.cfg["session"] = json!(s.name);
        s.cfg["agents"]["wiki"] = info["terminal_id"].clone();
        s.pane = info["pane_id"].as_str().unwrap().to_owned();
        s
    }
    fn cmd(&self) -> Command {
        let mut cmd = Command::new("herdr");
        cmd.args(["--session", &self.name])
            .env("HOME", self.d.0.path());
        cmd
    }
    pub(super) fn run(&self, args: &[&str]) -> String {
        let out = self.cmd().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "Herdr failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
    fn workspace(&self, program: &str) -> Value {
        let text = self.run(&[
            "workspace",
            "create",
            "--no-focus",
            "--env",
            &format!("TEST_PROGRAM={program}"),
        ]);
        serde_json::from_str::<Value>(&text).unwrap()["result"]["root_pane"].take()
    }
    pub(super) fn shell(&self) -> Value {
        let info = self.workspace("/bin/zsh");
        let pane = info["pane_id"].as_str().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        loop {
            let raw = self.run(&["pane", "process-info", "--pane", pane]);
            let processes = serde_json::from_str::<Value>(&raw).unwrap();
            if processes["result"]["process_info"]["foreground_processes"][0]["name"] == "zsh" {
                return info["terminal_id"].clone();
            }
            assert!(std::time::Instant::now() < deadline, "shell not ready");
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    pub(super) fn add(&self, kind: &str, binary: &str) -> Value {
        let info = self.workspace(self.d.path(binary).to_str().unwrap());
        let pane = info["pane_id"].as_str().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while !self
            .run(&["pane", "read", pane, "--source", "visible"])
            .contains("agent online")
        {
            assert!(
                std::time::Instant::now() < deadline,
                "isolated Herdr did not start"
            );
            std::thread::sleep(Duration::from_millis(30));
        }
        self.run(&[
            "pane",
            "report-agent",
            pane,
            "--source",
            "fixture",
            "--agent",
            kind,
            "--state",
            "idle",
        ]);
        info
    }
    pub(super) fn report(&self, id: &str) {
        let seq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        self.run(&[
            "pane",
            "report-agent-session",
            &self.pane,
            "--source",
            "herdr:codex",
            "--agent",
            "codex",
            "--seq",
            &seq.to_string(),
            "--session-start-source",
            "resume",
            "--agent-session-id",
            id,
        ]);
    }
}
impl Drop for Isolated {
    fn drop(&mut self) {
        let _ = self.cmd().args(["session", "stop", &self.name]).output();
        for _ in 0..50 {
            if self.server.0.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
pub(super) fn reply(api: &Api, tool: &str, text: &str) {
    for _ in 0..40 {
        let screen = api.ok(tool, json!({"agent":"wiki"}));
        if screen["screen"]
            .as_str()
            .unwrap()
            .replace('\n', "")
            .contains(text)
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("no matching reply")
}
