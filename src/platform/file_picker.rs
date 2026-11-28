use super::Host;
use anyhow::Result;
use eframe::egui;

pub struct SelectedFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

pub struct FilePicker {
    #[cfg(target_os = "android")]
    host: Host,
    #[cfg(not(target_os = "android"))]
    job: crate::job::Job<Option<SelectedFile>>,
}

impl FilePicker {
    pub fn open(_ctx: &egui::Context, _host: &Host, image: bool) -> Result<Self> {
        #[cfg(target_os = "android")]
        {
            _host.pick_asset(image)?;
            Ok(Self {
                host: _host.clone(),
            })
        }
        #[cfg(not(target_os = "android"))]
        {
            use crate::jellyfin::assets::{IMAGE_EXTENSIONS, MAX_ASSET_BYTES, SUBTITLE_EXTENSIONS};
            use anyhow::{Context, ensure};
            use std::io::Read;
            let (title, extensions) = if image {
                ("Choose image", IMAGE_EXTENSIONS)
            } else {
                ("Choose subtitle", SUBTITLE_EXTENSIONS)
            };
            let job = crate::job::Job::start(_ctx, move || {
                let Some(path) = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter(if image { "Images" } else { "Subtitles" }, extensions)
                    .pick_file()
                else {
                    return Ok(None);
                };
                let file =
                    std::fs::File::open(&path).context("Could not open the selected file")?;
                ensure!(file.metadata()?.is_file(), "Select a regular file");
                let mut bytes = Vec::new();
                file.take((MAX_ASSET_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= MAX_ASSET_BYTES, "Select a file under 20 MB");
                let name = path
                    .file_name()
                    .context("The file has no name")?
                    .to_string_lossy()
                    .into_owned();
                Ok(Some(SelectedFile { name, bytes }))
            });
            Ok(Self { job })
        }
    }

    pub fn take(&self, _ctx: &egui::Context) -> Option<Result<Option<SelectedFile>>> {
        #[cfg(target_os = "android")]
        {
            _ctx.request_repaint_after(std::time::Duration::from_millis(120));
            self.host.take_asset().transpose()
        }
        #[cfg(not(target_os = "android"))]
        self.job.take()
    }
}
