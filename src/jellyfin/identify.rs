use super::{Client, ItemKind, read, send};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ExternalId {
    pub name: String,
    pub key: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct SearchMatch {
    pub name: Option<String>,
    pub production_year: Option<u16>,
    pub search_provider_name: Option<String>,
    pub overview: Option<String>,
    pub image_url: Option<String>,
    #[serde(default)]
    pub provider_ids: BTreeMap<String, String>,
    #[serde(flatten)]
    other: BTreeMap<String, Value>,
}

impl SearchMatch {
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or("Unnamed match")
    }
}

impl Client {
    pub fn identification_ids(&self, id: &str) -> Result<Vec<ExternalId>> {
        read(self.get(&["Items", id, "ExternalIdInfos"]))
    }

    pub fn find_identification(
        &self,
        item: &str,
        kind: ItemKind,
        name: &str,
        year: Option<u16>,
        external_id: Option<(&str, &str)>,
    ) -> Result<Vec<SearchMatch>> {
        let kind = match kind {
            ItemKind::Movie => "Movie",
            ItemKind::Series => "Series",
            _ => bail!("Identify is available for movies and shows"),
        };
        let ids: BTreeMap<_, _> = external_id.into_iter().collect();
        ensure!(
            !name.is_empty() || !ids.is_empty(),
            "Enter a name or provider ID"
        );
        let mut search = json!({"ProviderIds": ids});
        if !name.is_empty() {
            search["Name"] = json!(name);
        }
        if let Some(year) = year {
            search["Year"] = json!(year);
        }
        read(self.post(
            &["Items", "RemoteSearch", kind],
            &json!({"ItemId": item, "SearchInfo": search}),
        ))
        .context("Could not search for matches")
    }

    pub fn apply_identification(
        &self,
        id: &str,
        choice: &SearchMatch,
        replace_images: bool,
    ) -> Result<()> {
        send(
            self.post(&["Items", "RemoteSearch", "Apply", id], choice)
                .query(&[("replaceAllImages", replace_images)])
                .timeout(Duration::from_secs(90)),
        )
        .context("Could not apply this match")?;
        Ok(())
    }
}
