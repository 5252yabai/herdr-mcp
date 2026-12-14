use super::{Agent, Foreground};
use crate::config::{Config, printable};
use anyhow::{Result, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

pub struct Client<'a> {
    session: &'a str,
}

impl Config {
    pub fn herdr(&self) -> Client<'_> {
        Client {
            session: &self.session,
        }
    }
}

impl Client<'_> {
    async fn output(&self, args: &[&str]) -> Result<String> {
        let mut cmd = Command::new("herdr");
        cmd.args(["--session", self.session])
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let out = timeout(Duration::from_secs(4), cmd.output()).await??;
        ensure!(out.status.success(), "Herdr unavailable");
        Ok(String::from_utf8(out.stdout)?)
    }

    async fn query<T: DeserializeOwned>(&self, args: &[&str]) -> Result<T> {
        #[derive(Deserialize)]
        struct Response<T> {
            result: T,
        }
        Ok(serde_json::from_str::<Response<T>>(&self.output(args).await?)?.result)
    }

    pub(super) async fn agents(&self) -> Result<Vec<Agent>> {
        #[derive(Deserialize)]
        struct List {
            agents: Vec<Agent>,
        }
        Ok(self.query::<List>(&["agent", "list"]).await?.agents)
    }

    pub async fn agent(&self, pane: &str) -> Result<Agent> {
        #[derive(Deserialize)]
        struct Current {
            agent: Agent,
        }
        Ok(self.query::<Current>(&["agent", "get", pane]).await?.agent)
    }

    pub(super) async fn foreground(&self, pane: &str) -> Result<Foreground> {
        #[derive(Deserialize)]
        struct Info {
            process_info: Foreground,
        }
        Ok(self
            .query::<Info>(&["pane", "process-info", "--pane", pane])
            .await?
            .process_info)
    }

    pub(super) async fn recognizes(&self, name: &str, kind: &str) -> Result<bool> {
        let report: Value = serde_json::from_str(
            &self
                .output(&[
                    "agent",
                    "explain",
                    "--file",
                    "/dev/null",
                    "--agent",
                    name,
                    "--json",
                ])
                .await?,
        )?;
        Ok(report["agent"] == kind
            && report["manifest_source"]
                .as_str()
                .is_some_and(|s| !s.is_empty()))
    }

    pub(super) async fn confirmed_idle(&self, pane: &str) -> Result<bool> {
        let state: Value =
            serde_json::from_str(&self.output(&["agent", "explain", pane, "--json"]).await?)?;
        Ok(state["state"] == "idle"
            && state["visible_idle"] == true
            && state["visible_blocker"] == false
            && state["visible_working"] == false)
    }

    pub async fn tab_title(&self, id: &str) -> Result<Option<String>> {
        let data: Value = self.query(&["tab", "get", id]).await?;
        let tab = &data["tab"];
        let label = tab["label"].as_str().unwrap_or_default().trim();
        Ok(
            (tab["tab_id"] == id && printable(label) && !label.is_empty() && !label.contains('/'))
                .then(|| label.chars().take(80).collect()),
        )
    }

    pub async fn visible_tail(&self, pane: &str, limit: usize) -> Result<String> {
        let screen = self
            .output(&["pane", "read", pane, "--source", "visible"])
            .await?;
        let text = screen.trim();
        let start = text
            .char_indices()
            .rev()
            .nth(limit - 1)
            .map_or(0, |(i, _)| i);
        Ok(text[start..].to_owned())
    }

    pub async fn prompt(&self, pane: &str, message: &str) -> Result<()> {
        self.query::<Value>(&["agent", "prompt", pane, message])
            .await?;
        Ok(())
    }

    pub async fn run(&self, pane: &str, message: &str) -> Result<()> {
        self.output(&["pane", "run", pane, message]).await?;
        Ok(())
    }
}
