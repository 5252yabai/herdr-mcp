use crate::{
    config::{Config, Discovery},
    herdr::{Agent, Target},
};
use anyhow::Result;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const PREVIEW_LIMIT: usize = 400;
const MAX_PREVIEWS: usize = 16;
const PARALLELISM: usize = 4;

impl Config {
    pub fn shared(&self, alias: &str) -> bool {
        self.agents.contains_key(alias) || self.discovery == Discovery::Read
    }
    async fn inspect(
        &self,
        alias: String,
        info: Agent,
        include_preview: bool,
    ) -> Result<Option<(String, Target, Option<String>)>> {
        let Some(target) = self.checked(info).await? else {
            return Ok(None);
        };
        let preview = if include_preview && self.shared(&alias) {
            self.visible_tail(&target, PREVIEW_LIMIT).await.ok()
        } else {
            None
        };
        Ok(Some((alias, target, preview)))
    }

    pub async fn overview(&self, may_send: bool) -> Result<Value> {
        let available = self.available().await?;
        let inspected = stream::iter(available.into_iter().enumerate())
            .map(|(i, (alias, info))| self.inspect(alias, info, i < MAX_PREVIEWS))
            .buffer_unordered(PARALLELISM)
            .collect::<Vec<_>>()
            .await;
        let current = self.available().await?;
        let mut unavailable = 0;
        let mut rows = BTreeMap::new();
        let mut verified=stream::iter(inspected)
            .map(|item|{
                let current=&current;
                async move{
                    let Some((alias,old,preview))=item? else{return Ok(None)};
                    let Some(info)=current.get(&alias) else{return Ok(None)};
                    let Some(latest)=self.checked(info.clone()).await? else{return Ok(None)};
                    if !old.same_session(&latest){return Ok(None)}
                    let mut row=json!({"state":latest.info.state(),"sendable":may_send&&self.ready(&alias,&latest).await?});
                    if let Some(text)=preview{row["preview"]=json!(text);}
                    Ok::<_,anyhow::Error>(Some((alias,row)))
                }
            }).buffer_unordered(PARALLELISM);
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
