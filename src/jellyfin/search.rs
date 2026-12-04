use super::{Client, Item, ItemKind, ItemPage, read_json, send_response};
use anyhow::Result;
use reqwest::StatusCode;
use serde::Deserialize;
use std::time::Duration;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchType {
    #[default]
    All,
    Movies,
    Shows,
    Episodes,
}

impl SearchType {
    pub const CHOICES: [(Self, &'static str); 4] = [
        (Self::All, "All"),
        (Self::Movies, "Movies"),
        (Self::Shows, "Shows"),
        (Self::Episodes, "Episodes"),
    ];

    fn types(self) -> &'static str {
        match self {
            Self::All => "Movie,Series,Episode,Video",
            Self::Movies => "Movie",
            Self::Shows => "Series",
            Self::Episodes => "Episode",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SearchHint {
    #[serde(flatten)]
    pub item: Item,
    pub series: Option<String>,
}

impl SearchHint {
    pub fn context(&self) -> String {
        if let Some(series) = &self.series {
            return series.clone();
        }
        let kind = match self.item.kind {
            ItemKind::Movie => "Movie",
            ItemKind::Series => "Show",
            ItemKind::Episode => "Episode",
            _ => "",
        };
        self.item
            .production_year
            .map_or_else(|| kind.to_owned(), |year| format!("{kind} · {year}"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Hints {
    search_hints: Vec<SearchHint>,
}

impl Client {
    pub fn search(&self, term: &str, kind: SearchType, start: usize) -> Result<ItemPage> {
        self.items(
            self.get(&["Items"]).query(&[
                ("searchTerm", term),
                ("recursive", "true"),
                ("includeItemTypes", kind.types()),
            ]),
            start,
        )
    }

    pub fn search_hints(&self, term: &str) -> Result<Vec<SearchHint>> {
        let response = self
            .get(&["Search", "Hints"])
            .query(&[
                ("searchTerm", term),
                ("userId", self.user_id.as_str()),
                ("limit", "6"),
                ("includeItemTypes", "Movie,Series,Episode"),
                ("includePeople", "false"),
                ("includeGenres", "false"),
                ("includeStudios", "false"),
                ("includeArtists", "false"),
            ])
            .timeout(Duration::from_secs(4))
            .send()
            .map_err(reqwest::Error::without_url)?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
        ) {
            return Ok(Vec::new());
        }
        let hints: Hints = read_json(send_response(response)?)?;
        Ok(hints
            .search_hints
            .into_iter()
            .filter(|hint| {
                matches!(
                    hint.item.kind,
                    ItemKind::Movie | ItemKind::Series | ItemKind::Episode
                )
            })
            .take(6)
            .collect())
    }
}
