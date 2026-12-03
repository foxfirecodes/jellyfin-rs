use super::{Client, Item, read};
use anyhow::Result;
use reqwest::Url;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Credit {
    pub id: Option<String>,
    pub name: Option<String>,
    pub role: Option<String>,
    #[serde(rename = "Type")]
    pub kind: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct ExternalLink {
    pub name: Option<String>,
    pub url: Option<String>,
}

impl ExternalLink {
    pub fn address(&self) -> Option<Url> {
        let url = Url::parse(self.url.as_deref()?).ok()?;
        (matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(url)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Similar {
    items: Option<Vec<Item>>,
}

impl Client {
    pub(crate) fn similar(&self, item: &str) -> Result<Vec<Item>> {
        let response: Similar = read(self.get(&["Items", item, "Similar"]).query(&[
            ("userId", self.user_id.as_str()),
            ("limit", "12"),
            ("fields", "PrimaryImageAspectRatio"),
        ]))?;
        Ok(response.items.unwrap_or_default())
    }

    pub(crate) fn extras(&self, item: &str, kind: ExtraKind) -> Result<Vec<Item>> {
        let route = match kind {
            ExtraKind::Trailer => "LocalTrailers",
            ExtraKind::SpecialFeature => "SpecialFeatures",
        };
        read(
            self.get(&["Items", item, route])
                .query(&[("userId", &self.user_id)]),
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ExtraKind {
    Trailer,
    SpecialFeature,
}
