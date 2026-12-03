use super::{Client, User, read, send};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ViewerPlayback {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_language_preference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_default_audio_track: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_language_preference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_next_episode_auto_play: Option<bool>,
}

impl ViewerPlayback {
    pub(super) fn from_configuration(configuration: &Map<String, Value>) -> Self {
        let text = |key| {
            configuration
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let flag = |key| configuration.get(key).and_then(Value::as_bool);
        Self {
            audio_language_preference: text("AudioLanguagePreference"),
            play_default_audio_track: flag("PlayDefaultAudioTrack"),
            subtitle_language_preference: text("SubtitleLanguagePreference"),
            subtitle_mode: text("SubtitleMode"),
            enable_next_episode_auto_play: flag("EnableNextEpisodeAutoPlay"),
        }
    }

    pub fn autoplay(&self) -> bool {
        self.enable_next_episode_auto_play.unwrap_or(true)
    }

    fn patch(&self, original: &Self, configuration: &mut Map<String, Value>) {
        let original = json!(original);
        let Value::Object(edited) = json!(self) else {
            unreachable!()
        };
        configuration.extend(
            edited
                .into_iter()
                .filter(|(field, value)| original.get(field) != Some(value)),
        );
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Language {
    pub display_name: String,
    #[serde(rename = "ThreeLetterISOLanguageName")]
    three_letter_iso_language_name: Option<String>,
    #[serde(rename = "TwoLetterISOLanguageName")]
    two_letter_iso_language_name: Option<String>,
    #[serde(default, rename = "ThreeLetterISOLanguageNames")]
    three_letter_iso_language_names: Vec<String>,
}

impl Language {
    pub fn code(&self) -> Option<&str> {
        self.three_letter_iso_language_name
            .as_deref()
            .or_else(|| {
                self.three_letter_iso_language_names
                    .first()
                    .map(String::as_str)
            })
            .filter(|code| !code.is_empty())
    }

    pub fn matches(&self, code: &str) -> bool {
        self.code()
            .is_some_and(|value| value.eq_ignore_ascii_case(code))
            || self
                .two_letter_iso_language_name
                .as_deref()
                .is_some_and(|value| value.eq_ignore_ascii_case(code))
            || self
                .three_letter_iso_language_names
                .iter()
                .any(|value| value.eq_ignore_ascii_case(code))
    }
}

impl Client {
    pub fn episode_autoplay(&self) -> bool {
        self.episode_autoplay
    }

    pub fn set_episode_autoplay(&mut self, viewer: &ViewerPlayback) {
        self.episode_autoplay = viewer.autoplay();
    }

    pub(super) fn user_configuration(&self) -> Result<Map<String, Value>> {
        let user: User = read(self.get(&["Users", "Me"]))?;
        user.configuration
            .context("Jellyfin did not return user settings")
    }

    pub(super) fn save_user_configuration(&self, configuration: &Map<String, Value>) -> Result<()> {
        send(
            self.post(&["Users", "Configuration"], configuration)
                .query(&[("userId", &self.user_id)]),
        )?;
        Ok(())
    }

    pub fn viewer_playback(&self) -> Result<ViewerPlayback> {
        Ok(ViewerPlayback::from_configuration(
            &self.user_configuration()?,
        ))
    }

    pub fn languages(&self) -> Result<Vec<Language>> {
        let mut languages: Vec<Language> = read(self.get(&["Localization", "Cultures"]))?;
        languages.retain(|language| language.code().is_some());
        languages.sort_unstable_by(|a, b| a.display_name.cmp(&b.display_name));
        Ok(languages)
    }

    pub fn save_viewer_playback(
        &self,
        original: &ViewerPlayback,
        edited: &ViewerPlayback,
    ) -> Result<ViewerPlayback> {
        // Jellyfin replaces the whole configuration. Use the latest copy so a change
        // made elsewhere while the form was open survives if its field was untouched.
        let mut configuration = self.user_configuration()?;
        edited.patch(original, &mut configuration);
        self.save_user_configuration(&configuration)?;
        Ok(ViewerPlayback::from_configuration(&configuration))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_save_keeps_fresh_configuration_and_writes_explicit_any_and_off() {
        let original = ViewerPlayback {
            audio_language_preference: Some("eng".into()),
            ..ViewerPlayback::default()
        };
        let edited = ViewerPlayback {
            audio_language_preference: Some(String::new()),
            enable_next_episode_auto_play: Some(false),
            ..original.clone()
        };
        let Value::Object(mut configuration) = json!({
            "AudioLanguagePreference": "deu",
            "SubtitleLanguagePreference": null,
            "SubtitleMode": "OnlyForced",
            "EnableNextEpisodeAutoPlay": true,
            "RememberSubtitleSelections": false,
            "GroupedFolders": ["movies"]
        }) else {
            unreachable!()
        };
        edited.patch(&original, &mut configuration);
        assert_eq!(
            Value::Object(configuration),
            json!({
                "AudioLanguagePreference": "",
                "SubtitleLanguagePreference": null,
                "SubtitleMode": "OnlyForced",
                "EnableNextEpisodeAutoPlay": false,
                "RememberSubtitleSelections": false,
                "GroupedFolders": ["movies"]
            })
        );
    }

    #[test]
    fn culture_aliases_match_saved_codes_and_missing_codes_have_no_choice() {
        let arabic: Language = serde_json::from_value(json!({
            "DisplayName": "Arabic",
            "TwoLetterISOLanguageName": "ar",
            "ThreeLetterISOLanguageName": "ara",
            "ThreeLetterISOLanguageNames": ["ara"]
        }))
        .unwrap();
        assert_eq!(arabic.code(), Some("ara"));
        assert!(arabic.matches("AR"));
        let unknown: Language = serde_json::from_value(json!({
            "DisplayName": "Unknown",
            "ThreeLetterISOLanguageName": null
        }))
        .unwrap();
        assert_eq!(unknown.code(), None);
    }
}
