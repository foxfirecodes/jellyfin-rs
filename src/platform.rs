#[cfg(target_os = "android")]
mod android;
#[cfg(not(target_os = "android"))]
mod desktop;

#[cfg(target_os = "android")]
pub use android::{Host, Player};
#[cfg(not(target_os = "android"))]
pub use desktop::{Command as PlayerCommand, Controls as PlayerControls, Track};
#[cfg(not(target_os = "android"))]
pub use desktop::{Host, Player};

use crate::jellyfin::PlaybackPosition;

#[derive(Clone, Default)]
pub enum PlayerStatus {
    #[default]
    Loading,
    Playing(PlaybackPosition),
    Finished {
        position: PlaybackPosition,
        completed: bool,
        error: Option<String>,
    },
}
