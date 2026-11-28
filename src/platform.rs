#[cfg(feature = "gstreamer-player")]
mod gst;
#[cfg(all(feature = "gstreamer-player", target_os = "android"))]
mod gst_android;

#[cfg(target_os = "android")]
mod android;
#[cfg(not(target_os = "android"))]
mod desktop;
pub mod file_picker;

#[cfg(target_os = "android")]
pub use android::{Host, Player, StartupCheckpoint};
#[cfg(not(target_os = "android"))]
pub use desktop::{
    Command as PlayerCommand, Controls as PlayerControls, Preferences as PlayerPreferences, Track,
};
#[cfg(not(target_os = "android"))]
pub use desktop::{Host, Player};

use crate::jellyfin::PlaybackPosition;

#[derive(Clone, Default)]
pub enum PlayerStatus {
    #[default]
    Loading,
    Playing {
        position: PlaybackPosition,
        buffering: bool,
    },
    Finished {
        position: PlaybackPosition,
        completed: bool,
        error: Option<String>,
    },
}

#[derive(Clone, Copy)]
pub enum PlaybackIntent {
    Pause(bool),
    Seek(i64),
    Stop,
    Next,
    Previous,
}
