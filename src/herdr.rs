use crate::config::{Config, Discovery, load, valid_thread};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{process::Command, time::timeout};

#[derive(Deserialize, Clone)]
pub struct Agent {
    pub terminal_id: String,
    pub pane_id: String,
    pub tab_id: Option<String>,
    pub cwd: Option<String>,
    pub foreground_cwd: Option<String>,
    agent: Option<String>,
    agent_status: Option<String>,
    #[serde(default)]
    pub(crate) agent_session: Value,
}
impl Agent {
    pub fn kind(&self) -> &str {
        self.agent.as_deref().unwrap_or("")
    }
    pub fn state(&self) -> &str {
        self.agent_status.as_deref().unwrap_or("")
    }
    pub fn thread(&self, cfg: &Config) -> Option<&str> {
        let s = &self.agent_session;
        let id = s["value"].as_str()?;
        (cfg.session_send.iter().any(|k| k == self.kind())
            && s["kind"] == "id"
            && s["source"] == format!("herdr:{}", self.kind())
            && s["agent"] == self.kind()
            && valid_thread(id))
        .then_some(id)
    }
}

#[derive(Deserialize)]
struct Process {
    name: String,
    pid: u64,
    argv0: Option<String>,
    argv: Option<Vec<String>>,
}

impl Process {
    fn script(&self) -> Option<&Path> {
        self.argv
            .as_ref()?
            .get(1)
            .filter(|s| !s.starts_with('-'))
            .map(Path::new)
    }
    fn label(&self) -> Option<&str> {
        let name = match self
            .name
            .trim_start_matches('-')
            .to_ascii_lowercase()
            .as_str()
        {
            "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh" | "csh" | "tcsh" | "nu" | "pwsh" => {
                return None;
            }
            "node" | "bun" | "python" | "python3" => {
                let script = self.script()?;
                match script.extension().and_then(|s| s.to_str()).unwrap_or("") {
                    "js" | "mjs" | "cjs" | "py" => script.file_stem()?.to_str()?,
                    _ => script.file_name()?.to_str()?,
                }
            }
            _ => &self.name,
        };
        (name.as_bytes().first()?.is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)))
        .then_some(name)
    }
}

#[derive(Deserialize)]
struct Foreground {
    foreground_process_group_id: Option<u64>,
    foreground_processes: Vec<Process>,
    shell_pid: Option<u64>,
}
impl Foreground {
    fn candidate(&self, info: &Agent, cfg: &Config) -> Option<&Process> {
        let children = &self.foreground_processes;
        let kind = info.kind();
        let thread = info.thread(cfg);
        if thread.is_none() || (kind != "claude" && children.len() == 1) {
            return match children.as_slice() {
                [p] => Some(p),
                _ => None,
            };
        }
        let group = self.foreground_process_group_id?;
        let mut matching = children
            .iter()
            .filter(|p| p.name.trim_end_matches(".exe") == kind);
        let agent = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        if agent.pid != group
            && !children.iter().any(|p| {
                p.pid == group
                    && ((p.name == "volta-shim" && p.argv0.as_deref() == Some(kind))
                        || (p.name == "node"
                            && p.script().and_then(Path::file_stem) == Some(kind.as_ref())))
            })
        {
            return None;
        }
        if children
            .iter()
            .any(|p| p.pid != group && p.pid != agent.pid && p.name != "node")
        {
            return None;
        }
        if kind == "claude" {
            let path = std::env::home_dir()?.join(format!(".claude/sessions/{}.json", agent.pid));
            let session: Value = load(&path).ok()?;
            if session["pid"] != agent.pid || session["sessionId"].as_str() != thread {
                return None;
            }
        }
        Some(agent)
    }
}

pub struct Target {
    pub info: Agent,
    pub pid: u64,
    pub dedicated: bool,
}

impl Config {
    pub async fn herdr(&self, args: &[&str]) -> Result<String> {
        let mut cmd = Command::new("herdr");
        cmd.args(["--session", &self.session])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let out = timeout(Duration::from_secs(4), cmd.output()).await??;
        ensure!(out.status.success(), "Herdr unavailable");
        Ok(String::from_utf8(out.stdout)?)
    }
    pub async fn query(&self, args: &[&str]) -> Result<Value> {
        let data: Value = serde_json::from_str(&self.herdr(args).await?)?;
        if args.starts_with(&["agent", "explain"]) {
            return Ok(data);
        }
        data.get("result")
            .cloned()
            .context("Invalid Herdr response")
    }
    pub async fn available(&self) -> Result<BTreeMap<String, Agent>> {
        let mut found = BTreeMap::new();
        if self.agents.is_empty() && self.discovery == Discovery::Off {
            return Ok(found);
        }
        let list = self.query(&["agent", "list"]).await?;
        let agents: Vec<Agent> = serde_json::from_value(list["agents"].clone())?;
        let mut counts = BTreeMap::new();
        for agent in &agents {
            if let Some(id) = agent.thread(self) {
                *counts.entry(id.to_owned()).or_insert(0) += 1;
            }
        }
        let mut duplicates = HashSet::new();
        for a in agents {
            let mut manual = false;
            for (name, id) in &self.agents {
                if id == &a.terminal_id {
                    found.insert(name.clone(), a.clone());
                    manual = true;
                }
            }
            if manual || self.discovery == Discovery::Off || a.kind().is_empty() {
                continue;
            }
            let id = a.thread(self);
            if id.is_some_and(|t| counts[t] > 1) {
                continue;
            }
            let alias = id
                .and_then(|v| {
                    self.session_aliases
                        .iter()
                        .find(|(_, t)| *t == v)
                        .map(|(k, _)| k.clone())
                })
                .unwrap_or_else(|| {
                    let hash = format!("{:x}", Sha256::digest(id.unwrap_or(&a.terminal_id)));
                    format!("{}-{}", a.kind(), &hash[..8])
                });
            if self.agents.contains_key(&alias) || duplicates.contains(&alias) {
                continue;
            }
            if found.remove(&alias).is_some() {
                duplicates.insert(alias);
            } else {
                found.insert(alias, a);
            }
        }
        Ok(found)
    }
    pub async fn checked(&self, info: Agent) -> Result<Option<Target>> {
        let data = self
            .query(&["pane", "process-info", "--pane", &info.pane_id])
            .await?;
        let fg: Foreground = serde_json::from_value(data["process_info"].clone())?;
        let Some(p) = fg.candidate(&info, self) else {
            return Ok(None);
        };
        let Some(name) = p.label() else {
            return Ok(None);
        };
        let report = self
            .query(&[
                "agent",
                "explain",
                "--file",
                "/dev/null",
                "--agent",
                name,
                "--json",
            ])
            .await?;
        if report["agent"] != info.kind()
            || report["manifest_source"].as_str().is_none_or(str::is_empty)
        {
            return Ok(None);
        }
        Ok(Some(Target {
            info,
            pid: p.pid,
            dedicated: Some(p.pid) == fg.shell_pid,
        }))
    }
    pub async fn status(&self, may_send: bool) -> Result<Value> {
        let mut states = BTreeMap::new();
        let mut sendable = vec![];
        for (alias, info) in self.available().await? {
            if let Some(target) = self.checked(info).await? {
                if !self.session_send.is_empty() && may_send && self.ready(&alias, &target).await? {
                    sendable.push(alias.clone());
                }
                states.insert(alias, target.info.agent_status);
            }
        }
        let mut result = json!({"machine":self.machine,"agents":states});
        if !self.session_send.is_empty() {
            result["sendable"] = json!(sendable);
        }
        Ok(result)
    }
}
impl Config {
    pub async fn target(&self, alias: &str) -> Result<Target> {
        ensure!(self.shared(alias), "Not shared");
        let info = self
            .available()
            .await?
            .remove(alias)
            .context("Agent unavailable")?;
        self.checked(info).await?.context("Unverified agent")
    }
    pub async fn visible_tail(&self, target: &Target, limit: usize) -> Result<String> {
        let screen = self
            .herdr(&["pane", "read", &target.info.pane_id, "--source", "visible"])
            .await?;
        let text = screen.trim();
        let start = text
            .char_indices()
            .rev()
            .nth(limit - 1)
            .map_or(0, |(i, _)| i);
        Ok(text[start..].to_owned())
    }
    pub async fn read(&self, alias: &str) -> Result<Value> {
        let target = self.target(alias).await?;
        let screen = self.visible_tail(&target, 2000).await?;
        let latest = self.target(alias).await?;
        ensure!(target.same_session(&latest), "Agent changed during read");
        Ok(json!({"agent":alias,"screen":screen}))
    }
}
impl Target {
    pub fn same_session(&self, other: &Self) -> bool {
        self.pid == other.pid
            && self.info.terminal_id == other.info.terminal_id
            && self.info.pane_id == other.info.pane_id
            && self.info.kind() == other.info.kind()
            && self.info.agent_session == other.info.agent_session
    }
}
