use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Discovery {
    #[default]
    Off,
    Status,
    Read,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Config {
    pub(crate) machine: String,
    #[serde(skip)]
    pub(crate) threads: Option<BTreeMap<String, String>>,
    #[serde(default, deserialize_with = "prefix")]
    pub(crate) tool_prefix: Option<String>,
    #[serde(default = "default_session")]
    pub(crate) session: String,
    #[serde(default)]
    pub(crate) discovery: Discovery,
    pub(crate) agents: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) writable: Vec<String>,
    #[serde(default)]
    pub(crate) session_send: Vec<String>,
    #[serde(default)]
    pub(crate) session_aliases: BTreeMap<String, String>,
}

fn default_session() -> String {
    "default".into()
}
fn prefix<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

pub(crate) fn printable(s: &str) -> bool {
    use unicode_general_category::{GeneralCategory::*, get_general_category};
    s.chars().all(|c| {
        c == ' '
            || !matches!(
                get_general_category(c),
                Control
                    | Format
                    | PrivateUse
                    | Unassigned
                    | LineSeparator
                    | ParagraphSeparator
                    | SpaceSeparator
            )
    })
}

pub(crate) fn valid_thread(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

pub(crate) fn valid_request_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && safe_id(id)
}

pub(crate) fn safe_id(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Config {
    pub(crate) fn sending(&self) -> bool {
        !self.session_send.is_empty() || !self.writable.is_empty() || self.threads.is_some()
    }

    pub(crate) fn load(root: &Path) -> Result<Self> {
        #[derive(Deserialize)]
        struct StoredConfig {
            public_host: Option<serde::de::IgnoredAny>,
            #[serde(flatten)]
            config: Config,
        }
        let stored: StoredConfig = load(&root.join("config.json"))?;
        ensure!(
            stored.public_host.is_none(),
            "Stop forwarding the local port, remove public_host and use remote install for OAuth access"
        );
        stored.config.validate()?;
        Ok(stored.config)
    }

    pub(crate) fn queue(root: &Path) -> Result<Self> {
        let threads: BTreeMap<String, String> = load(&root.join("local-threads.json"))?;
        ensure!(
            threads.values().all(|id| valid_thread(id)),
            "Invalid thread"
        );
        Ok(Self {
            machine: "local-codex".into(),
            tool_prefix: Some(String::new()),
            threads: Some(threads),
            ..Self::default()
        })
    }

    fn validate(&self) -> Result<()> {
        let p = self.tool_prefix.as_ref().unwrap_or(&self.machine);
        ensure!(
            printable(&self.machine)
                && !self.machine.trim().is_empty()
                && safe_id(p)
                && p.len() <= 57,
            "Invalid name or prefix"
        );
        ensure!(
            self.writable.iter().all(|k| self.agents.contains_key(k)),
            "Unknown writable alias"
        );
        ensure!(
            self.session_send.is_empty() || self.discovery == Discovery::Read,
            "Session delivery requires read discovery"
        );
        ensure!(
            self.session_send
                .iter()
                .all(|s| matches!(s.as_str(), "codex" | "claude")),
            "Invalid session delivery policy"
        );
        let mut seen = HashSet::new();
        for (alias, id) in &self.session_aliases {
            ensure!(
                !alias.is_empty()
                    && !self.agents.contains_key(alias)
                    && valid_thread(id)
                    && seen.insert(id),
                "Invalid session alias"
            );
        }
        Ok(())
    }
}

pub(crate) fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

pub(crate) fn random() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("No secure randomness"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn rotate(path: &Path) -> Result<()> {
    let tmp = path.with_extension("new");
    use std::io::Write;
    fs::File::create_new(&tmp)?.write_all(random()?.as_bytes())?;
    fs::rename(tmp, path)?;
    Ok(())
}

pub(crate) fn init(root: &Path, machine: Option<String>, prefix: String) -> Result<()> {
    let machine = match machine {
        Some(v) => v,
        None => String::from_utf8(
            std::process::Command::new("/bin/hostname")
                .arg("-s")
                .output()?
                .stdout,
        )?
        .trim()
        .to_string(),
    };
    let cfg = Config {
        machine,
        tool_prefix: Some(prefix),
        session: default_session(),
        ..Default::default()
    };
    cfg.validate()?;
    fs::create_dir_all(root)?;
    ensure!(!root.join("secret").exists(), "Secret already exists");
    let file = fs::File::create_new(root.join("config.json"))
        .context("Cannot initialize configuration")?;
    serde_json::to_writer_pretty(file, &cfg)?;
    rotate(&root.join("secret"))
}

pub(crate) fn now() -> f64 {
    #[cfg(debug_assertions)]
    if let Some(file) = std::env::var_os("HERDR_TEST_CLOCK") {
        return fs::read_to_string(file).unwrap().parse().unwrap();
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}
