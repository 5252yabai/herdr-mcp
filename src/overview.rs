use crate::{
    config::{Config, Discovery, printable},
    herdr::{Agent, Target},
};
use anyhow::Result;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const PREVIEW_LIMIT: usize = 400;
const MAX_PREVIEWS: usize = 16;
const PARALLELISM: usize = 4;

struct Snapshot {
    alias: String,
    target: Target,
    preview: Option<String>,
    title: Option<String>,
}

impl Agent {
    fn project(&self) -> Option<&str> {
        self.foreground_cwd
            .as_deref()
            .into_iter()
            .chain(self.cwd.as_deref())
            .filter_map(|dir| Path::new(dir).file_name()?.to_str())
            .find(|name| printable(name) && name.len() <= 255)
    }
}

impl Config {
    pub fn shared(&self, alias: &str) -> bool {
        self.agents.contains_key(alias) || self.discovery == Discovery::Read
    }

    async fn tab_title(&self, id: Option<&str>) -> Option<String> {
        let id = id?;
        let data = self.query(&["tab", "get", id]).await.ok()?;
        let tab = &data["tab"];
        let label = tab["label"].as_str()?.trim();
        (tab["tab_id"] == id && printable(label) && !label.is_empty() && !label.contains('/'))
            .then(|| label.chars().take(80).collect())
    }

    async fn inspect(
        &self,
        alias: String,
        info: Agent,
        include_preview: bool,
    ) -> Result<Option<Snapshot>> {
        let Some(target) = self.checked(info).await? else {
            return Ok(None);
        };
        let (title, preview) = if self.shared(&alias) {
            let title = self.tab_title(target.info.tab_id.as_deref()).await;
            let preview = if include_preview {
                self.visible_tail(&target, PREVIEW_LIMIT).await.ok()
            } else {
                None
            };
            (title, preview)
        } else {
            (None, None)
        };
        Ok(Some(Snapshot {
            alias,
            target,
            title,
            preview,
        }))
    }

    async fn verify(
        &self,
        item: Result<Option<Snapshot>>,
        current: &BTreeMap<String, Agent>,
        may_send: bool,
    ) -> Result<Option<(String, Value)>> {
        let Some(Snapshot {
            alias,
            target,
            preview,
            title,
        }) = item?
        else {
            return Ok(None);
        };
        let Some(info) = current.get(&alias) else {
            return Ok(None);
        };
        if info.tab_id != target.info.tab_id || info.project() != target.info.project() {
            return Ok(None);
        }
        let Some(latest) = self.checked(info.clone()).await? else {
            return Ok(None);
        };
        if !target.same_session(&latest) {
            return Ok(None);
        }
        let sendable = may_send && self.ready(&alias, &latest).await?;
        let mut row = json!({"state":info.state(),"sendable":sendable});
        if self.shared(&alias) {
            if let Some(project) = info.project() {
                row["project"] = json!(project)
            }
            if let Some(label) = title {
                row["title"] = json!(label)
            }
            if let Some(text) = preview {
                row["preview"] = json!(text)
            }
        }
        Ok(Some((alias, row)))
    }

    pub async fn overview(&self, may_send: bool, project: Option<&str>) -> Result<Value> {
        let mut available = self.available().await?;
        if let Some(filter) = project {
            available.retain(|alias, info| self.shared(alias) && info.project() == Some(filter));
        }
        let inspected = stream::iter(available.into_iter().enumerate())
            .map(|(i, (alias, info))| self.inspect(alias, info, i < MAX_PREVIEWS))
            .buffer_unordered(PARALLELISM)
            .collect::<Vec<_>>()
            .await;
        let current = self.available().await?;
        let mut unavailable = 0;
        let mut rows = BTreeMap::new();
        let mut verified = stream::iter(inspected)
            .map(|item| self.verify(item, &current, may_send))
            .buffer_unordered(PARALLELISM);
        while let Some(item) = verified.next().await {
            match item {
                Ok(Some((alias, row))) => {
                    rows.insert(alias, row);
                }
                Ok(None) => {}
                Err(_) => unavailable += 1,
            }
        }
        Ok(json!({"machine":self.machine,"agents":rows,"unavailable":unavailable}))
    }
}
