use crate::jellyfin::Client;
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct TileLayout {
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub thumbnail_count: u32,
    pub interval: u32,
    #[serde(
        rename = "JellyfinRustVersion",
        skip_serializing_if = "Option::is_none"
    )]
    version: Option<String>,
}

impl TileLayout {
    pub(super) fn valid(&self) -> bool {
        (1..=1920).contains(&self.width)
            && (1..=1080).contains(&self.height)
            && (1..=32).contains(&self.tile_width)
            && (1..=32).contains(&self.tile_height)
            && u64::from(self.width)
                * u64::from(self.height)
                * u64::from(self.tile_width)
                * u64::from(self.tile_height)
                <= 8_388_608
            && self.thumbnail_count > 0
            && self.interval > 0
    }

    #[cfg(not(target_os = "android"))]
    pub(crate) fn location(&self, millis: i64) -> (u32, u32, u32) {
        let sample = (millis.max(0) as u64 / u64::from(self.interval))
            .min(u64::from(self.thumbnail_count - 1)) as u32;
        let per_tile = self.tile_width * self.tile_height;
        let local = sample % per_tile;
        (
            sample / per_tile,
            local % self.tile_width,
            local / self.tile_width,
        )
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Tiles {
    #[serde(flatten)]
    pub layout: TileLayout,
    pub template: String,
    #[cfg(not(target_os = "android"))]
    #[serde(skip)]
    http: reqwest::blocking::Client,
}

impl PartialEq for Tiles {
    fn eq(&self, other: &Self) -> bool {
        self.layout == other.layout && self.template == other.template
    }
}

impl Client {
    pub(super) fn tiles(&self, source: &str, layout: TileLayout) -> Tiles {
        let mut url = self.url(&[
            "Videos",
            source,
            "Trickplay",
            &layout.width.to_string(),
            "__tile__.jpg",
        ]);
        url.query_pairs_mut()
            .append_pair("MediaSourceId", source)
            .append_pair("ApiKey", &self.token);
        if let Some(version) = &layout.version {
            url.query_pairs_mut().append_pair("Version", version);
        }
        Tiles {
            layout,
            template: url.to_string(),
            #[cfg(not(target_os = "android"))]
            http: self.http.clone(),
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Tiles {
    pub(crate) fn image(&self, index: u32) -> anyhow::Result<eframe::egui::ColorImage> {
        use std::{
            io::{Cursor, Read},
            time::Duration,
        };
        let url = self
            .template
            .replace("/__tile__.jpg?", &format!("/{index}.jpg?"));
        let response = super::super::send(self.http.get(url).timeout(Duration::from_secs(8)))?;
        let mut bytes = Vec::new();
        response.take(8_388_609).read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() <= 8_388_608, "Trickplay tile is too large");
        let width = self.layout.width * self.layout.tile_width;
        let height = self.layout.height * self.layout.tile_height;
        let mut reader =
            image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(width);
        limits.max_image_height = Some(height);
        reader.limits(limits);
        let image = reader.decode()?.into_rgba8();
        anyhow::ensure!(
            image.dimensions() == (width, height),
            "Unexpected trickplay tile layout"
        );
        Ok(eframe::egui::ColorImage::from_rgba_unmultiplied(
            [width as usize, height as usize],
            image.as_raw(),
        ))
    }
}
