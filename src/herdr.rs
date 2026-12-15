mod cli;
mod delivery;
mod overview;

use crate::config::{Config, Discovery, load, valid_thread};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

#[derive(Deserialize, Clone)]
struct Agent {
    terminal_id: String,
    pane_id: String,
    tab_id: Option<String>,
    cwd: Option<String>,
    foreground_cwd: Option<String>,
    agent: Option<String>,
    agent_status: Option<String>,
    #[serde(default)]
    agent_session: Value,
}
impl Agent {
    fn kind(&self) -> &str {
        self.agent.as_deref().unwrap_or("")
    }
    fn state(&self) -> &str {
        self.agent_status.as_deref().unwrap_or("")
    }
    fn thread(&self, cfg: &Config) -> Option<&str> {
        self.reported_thread()
            .filter(|_| cfg.session_send.iter().any(|k| k == self.kind()))
    }
    fn reported_thread(&self) -> Option<&str> {
        let s = &self.agent_session;
        let id = s["value"].as_str()?;
        (s["kind"] == "id"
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
    #[cfg(target_os = "macos")]
    fn is_claude_caffeinate(&self, parent: u64) -> bool {
        let Some([_, idle, timeout, seconds]) = self.argv.as_deref() else {
            return false;
        };
        if self.name != "caffeinate"
            || idle != "-i"
            || timeout != "-t"
            || !seconds.parse::<u32>().is_ok_and(|s| s > 0)
        {
            return false;
        }
        let Ok(pid) = i32::try_from(self.pid) else {
            return false;
        };
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        if path.get(..len as usize) != Some(b"/usr/bin/caffeinate") {
            return false;
        }
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            ) == size
                && u64::from(info.assume_init().pbi_ppid) == parent
        }
    }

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
        if let [only] = children.as_slice()
            && (kind != "claude" || info.thread(cfg).is_none())
        {
            return Some(only);
        }
        let thread = if kind == "claude" {
            info.reported_thread()?
        } else {
            info.thread(cfg)?
        };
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
        for p in children {
            if p.pid == group || p.pid == agent.pid || p.name == "node" {
                continue;
            }
            #[cfg(target_os = "macos")]
            if kind == "claude" && p.is_claude_caffeinate(agent.pid) {
                continue;
            }
            return None;
        }
        if kind == "claude" {
            let path = std::env::home_dir()?.join(format!(".claude/sessions/{}.json", agent.pid));
            let session: Value = load(&path).ok()?;
            if session["pid"] != agent.pid || session["sessionId"].as_str() != Some(thread) {
                return None;
            }
        }
        Some(agent)
    }
}

struct Target {
    info: Agent,
    pid: u64,
    dedicated: bool,
}

impl Config {
    fn shared(&self, alias: &str) -> bool {
        self.agents.contains_key(alias) || self.discovery == Discovery::Read
    }

    async fn available(&self) -> Result<BTreeMap<String, Agent>> {
        let mut found = BTreeMap::new();
        if self.agents.is_empty() && self.discovery == Discovery::Off {
            return Ok(found);
        }
        let agents = self.list_agents().await?;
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
    async fn checked(&self, info: Agent) -> Result<Option<Target>> {
        let fg = self.foreground(&info.pane_id).await?;
        let Some(p) = fg.candidate(&info, self) else {
            return Ok(None);
        };
        let Some(name) = p.label() else {
            return Ok(None);
        };
        if !self.recognizes(name, info.kind()).await? {
            return Ok(None);
        }
        Ok(Some(Target {
            info,
            pid: p.pid,
            dedicated: Some(p.pid) == fg.shell_pid,
        }))
    }
    pub(crate) async fn status(&self, may_send: bool) -> Result<Value> {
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

    async fn target(&self, alias: &str) -> Result<Target> {
        ensure!(self.shared(alias), "Not shared");
        let info = self
            .available()
            .await?
            .remove(alias)
            .context("Agent unavailable")?;
        self.checked(info).await?.context("Unverified agent")
    }
    async fn ready(&self, alias: &str, target: &Target) -> Result<bool> {
        if self.agents.contains_key(alias) {
            return self.dedicated_ready(alias, target).await;
        }
        let agent = &target.info;
        if agent.thread(self).is_none() {
            return Ok(false);
        }
        match (agent.kind(), agent.state()) {
            ("codex", "working" | "idle" | "done") => Ok(true),
            ("claude", "idle" | "done") => self.confirmed_idle(&agent.pane_id).await,
            _ => Ok(false),
        }
    }
    async fn dedicated_ready(&self, alias: &str, target: &Target) -> Result<bool> {
        let agent = &target.info;
        if !self.writable.iter().any(|k| k == alias) || !target.dedicated {
            return Ok(false);
        }
        match agent.state() {
            "idle" => Ok(true),
            "done" => self.confirmed_idle(&agent.pane_id).await,
            _ => Ok(false),
        }
    }
    pub(crate) async fn read(&self, alias: &str) -> Result<Value> {
        let target = self.target(alias).await?;
        let screen = self.visible_tail(&target.info.pane_id, 2000).await?;
        let latest = self.target(alias).await?;
        ensure!(target.same_session(&latest), "Agent changed during read");
        Ok(json!({"agent":alias,"screen":screen}))
    }
}
impl Target {
    fn same_session(&self, other: &Self) -> bool {
        self.pid == other.pid
            && self.info.terminal_id == other.info.terminal_id
            && self.info.pane_id == other.info.pane_id
            && self.info.kind() == other.info.kind()
            && self.info.agent_session == other.info.agent_session
    }
}
