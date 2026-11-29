use super::{PlaybackIntent, PlayerStatus};
use crate::cache::Cache;
use crate::jellyfin::{Client, Item, ItemKind, PlaybackPosition, Quality, Stream};
use anyhow::{Context, Result};
use jni::{
    Env, EnvUnowned, JValue, JavaVM, NativeMethod, errors, jni_sig, jni_str,
    objects::{JByteArray, JClass, JIntArray, JLongArray, JObject, JObjectArray, JString},
    refs::Global,
    strings::JNIString,
};
use std::sync::Arc;
use winit::platform::android::activity::AndroidApp;

#[derive(Clone)]
pub struct Host(AndroidApp, Option<crate::playback::Journal>, bool);

#[repr(i32)]
pub enum StartupCheckpoint {
    NativeHostOpening = 4,
    NativeHostReady = 5,
    SettingsReading = 6,
    SettingsRead = 7,
    NoSavedSession = 8,
    RestoreRequest = 9,
    RestoreAccepted = 10,
    RestoreRejected = 11,
    RestoreFailed = 12,
    PlaybackRecovery = 13,
    PlaybackRecovered = 14,
    HomeCacheReading = 15,
    HomeCacheRead = 16,
    FirstUpdate = 17,
    FirstFrameBuilt = 18,
    SessionCreating = 19,
    SessionReady = 20,
}

impl Host {
    pub fn new(app: AndroidApp) -> Result<Self> {
        let mut host = Self(app, None, false);
        host.startup(StartupCheckpoint::NativeHostOpening);
        host.1 = host
            .0
            .internal_data_path()
            .map(|path| crate::playback::Journal::open(path.join("playback-checkpoints.json")));
        host.2 = host.with(|env, activity| {
            let class = env.get_object_class(activity)?;
            // SAFETY: The static HostActivity methods match the registered JNI signatures.
            unsafe {
                env.register_native_methods(
                    &class,
                    &[
                        NativeMethod::from_raw_parts(
                            jni_str!("checkpointPlayback"),
                            jni_str!("(JJZ)V"),
                            checkpoint_playback as *mut std::ffi::c_void,
                        ),
                        NativeMethod::from_raw_parts(
                            jni_str!("controlOrigin"),
                            jni_str!("(Ljava/lang/String;)Ljava/lang/String;"),
                            control_origin as *mut std::ffi::c_void,
                        ),
                        NativeMethod::from_raw_parts(
                            jni_str!("sendFeedback"),
                            jni_str!("(Ljava/lang/String;Ljava/lang/String;)J"),
                            send_feedback as *mut std::ffi::c_void,
                        ),
                    ],
                )
            }?;
            env.call_method(
                activity,
                jni_str!("isTelevision"),
                jni_sig!(() -> bool),
                &[],
            )?
            .z()
        })?;
        host.startup(StartupCheckpoint::NativeHostReady);
        Ok(host)
    }

    pub fn startup(&self, checkpoint: StartupCheckpoint) {
        let _ = self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("traceStartup"),
                jni_sig!((i32) -> ()),
                &[JValue::Int(checkpoint as i32)],
            )
            .map(|_| ())
        });
    }

    pub fn journal(&self) -> Option<&crate::playback::Journal> {
        self.1.as_ref()
    }

    pub fn is_television(&self) -> bool {
        self.2
    }

    pub fn scroll_touch_slop(&self) -> f32 {
        self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("scrollTouchSlop"),
                jni_sig!(() -> i32),
                &[],
            )?
            .i()
        })
        .unwrap_or(8) as f32
    }

    pub fn fling_scroll(&self, speed: i32, position: i32, limit: i32) -> bool {
        self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("flingScroll"),
                jni_sig!((i32, i32, i32) -> bool),
                &[
                    JValue::Int(speed),
                    JValue::Int(position),
                    JValue::Int(limit),
                ],
            )?
            .z()
        })
        .unwrap_or(false)
    }

    pub fn scroll_fling_position(&self) -> Option<f32> {
        let pixels = self
            .with(|env, activity| {
                env.call_method(
                    activity,
                    jni_str!("scrollFlingPosition"),
                    jni_sig!(() -> i32),
                    &[],
                )?
                .i()
            })
            .ok()?;
        (pixels >= 0).then_some(pixels as f32)
    }

    pub fn media3_profile(&self) -> Result<serde_json::Value> {
        let profile = self.with(|env, activity| {
            let value = env
                .call_method(
                    activity,
                    jni_str!("media3Capabilities"),
                    jni_sig!(() -> JString),
                    &[],
                )?
                .l()?;
            let value = env.cast_local::<JString>(value)?;
            Ok(value.try_to_string(env)?)
        })?;
        serde_json::from_str(&profile).context("Invalid Android Media3 device profile")
    }

    pub fn safe_area(&self, ctx: &eframe::egui::Context) -> eframe::egui::Margin {
        let insets = self
            .with(|env, activity| {
                let value = env
                    .call_method(activity, jni_str!("safeInsets"), jni_sig!(() -> [i32]), &[])?
                    .l()?;
                let value = env.cast_local::<JIntArray>(value)?;
                let mut insets = [0; 4];
                value.get_region(env, 0, &mut insets)?;
                Ok(insets)
            })
            .unwrap_or_default();
        let [top, right, bottom, left] =
            insets.map(|value| (value as f32 / ctx.pixels_per_point()).ceil() as i8);
        eframe::egui::Margin {
            top,
            right,
            bottom,
            left,
        }
    }

    fn with<T>(
        &self,
        call: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> errors::Result<T>,
    ) -> Result<T> {
        let vm = JavaVM::singleton()?;
        vm.attach_current_thread_for_scope(|env| {
            let raw = self.0.activity_as_ptr().cast();
            // SAFETY: The AndroidApp owns this global reference for the duration of the call.
            let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw)? };
            call(env, activity.as_ref())
        })
        .context("Android activity call failed")
    }

    pub fn show_login(&self, server: &str, name: &str) -> Result<()> {
        self.with(|env, activity| {
            let server = env.new_string(server)?;
            let name = env.new_string(name)?;
            env.call_method(
                activity,
                jni_str!("showLogin"),
                jni_sig!((JString, JString) -> ()),
                &[JValue::Object(&server), JValue::Object(&name)],
            )?;
            Ok(())
        })
    }

    pub fn take_credentials(&self) -> Result<Option<[String; 3]>> {
        self.with(|env, activity| {
            let result = env
                .call_method(
                    activity,
                    jni_str!("takeCredentials"),
                    jni_sig!(() -> [JString]),
                    &[],
                )?
                .l()?;
            if result.is_null() {
                return Ok(None);
            }
            let values = env.cast_local::<JObjectArray<JString>>(result)?;
            let mut credentials = [String::new(), String::new(), String::new()];
            for (index, value) in credentials.iter_mut().enumerate() {
                *value = values
                    .get_element(env, index)?
                    .mutf8_chars(env)?
                    .to_str()
                    .into_owned();
            }
            Ok(Some(credentials))
        })
    }

    pub fn take_quick_connect_server(&self) -> Result<Option<String>> {
        self.take_text(jni_str!("takeQuickConnectServer"))
    }

    pub fn take_quick_connect_code(&self) -> Result<Option<String>> {
        self.take_text(jni_str!("takeQuickConnectCode"))
    }

    pub fn take_quick_connect_cancel(&self) -> Result<bool> {
        self.with(|env, activity| {
            Ok(env
                .call_method(
                    activity,
                    jni_str!("takeQuickConnectCancel"),
                    jni_sig!(() -> bool),
                    &[],
                )?
                .z()?)
        })
    }

    pub fn show_quick_connect(&self, message: &str, code: &str) -> Result<()> {
        self.with(|env, activity| {
            let message = env.new_string(message)?;
            let code = env.new_string(code)?;
            env.call_method(
                activity,
                jni_str!("showQuickConnect"),
                jni_sig!((JString, JString) -> ()),
                &[JValue::Object(&message), JValue::Object(&code)],
            )?;
            Ok(())
        })
    }

    pub fn dismiss_quick_connect(&self) {
        let _ = self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("dismissQuickConnect"),
                jni_sig!(() -> ()),
                &[],
            )?;
            Ok(())
        });
    }

    pub fn prompt_quick_connect_approval(&self) -> Result<()> {
        self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("promptQuickConnectApproval"),
                jni_sig!(() -> ()),
                &[],
            )?;
            Ok(())
        })
    }

    pub fn finish_quick_connect_approval(&self, error: &str) -> Result<()> {
        self.with(|env, activity| {
            let error = env.new_string(error)?;
            env.call_method(
                activity,
                jni_str!("finishQuickConnectApproval"),
                jni_sig!((JString) -> ()),
                &[JValue::Object(&error)],
            )?;
            Ok(())
        })
    }

    pub fn show_search(&self, dialog: &str, term: &str) -> Result<()> {
        self.with(|env, activity| {
            let dialog = env.new_string(dialog)?;
            let term = env.new_string(term)?;
            env.call_method(
                activity,
                jni_str!("showSearch"),
                jni_sig!((JString, JString) -> ()),
                &[JValue::Object(&dialog), JValue::Object(&term)],
            )?;
            Ok(())
        })
    }

    pub fn show_control(&self, screen: &str) -> Result<()> {
        self.with(|env, activity| {
            let screen = env.new_string(screen)?;
            env.call_method(
                activity,
                jni_str!("showControl"),
                jni_sig!((JString) -> ()),
                &[JValue::Object(&screen)],
            )?;
            Ok(())
        })
    }

    pub fn render_search_hints(&self, hints: &str) -> Result<()> {
        self.with(|env, activity| {
            let hints = env.new_string(hints)?;
            env.call_method(
                activity,
                jni_str!("renderSearchHints"),
                jni_sig!((JString) -> ()),
                &[JValue::Object(&hints)],
            )?;
            Ok(())
        })
    }

    pub fn take_search(&self) -> Result<Option<String>> {
        self.with(|env, activity| {
            let result = env
                .call_method(
                    activity,
                    jni_str!("takeSearch"),
                    jni_sig!(() -> JString),
                    &[],
                )?
                .l()?;
            if result.is_null() {
                return Ok(None);
            }
            let result = env.cast_local::<JString>(result)?;
            Ok(Some(result.mutf8_chars(env)?.to_str().into_owned()))
        })
    }

    pub fn prompt_sync_group(&self) -> Result<()> {
        self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("promptSyncGroup"),
                jni_sig!(() -> ()),
                &[],
            )?;
            Ok(())
        })
    }

    pub fn show_sync_notice(&self, message: &str) {
        let _ = self.with(|env, activity| {
            let message = env.new_string(message)?;
            env.call_method(
                activity,
                jni_str!("showSyncNotice"),
                jni_sig!((JString) -> ()),
                &[JValue::Object(&message)],
            )?;
            Ok(())
        });
    }

    pub fn dismiss_player_transition(&self) {
        let _ = self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("dismissPlayerTransition"),
                jni_sig!(() -> ()),
                &[],
            )?;
            Ok(())
        });
    }

    pub fn take_sync_group_name(&self) -> Result<Option<String>> {
        self.take_text(jni_str!("takeSyncGroupName"))
    }

    pub fn take_player_sync_action(&self) -> Result<Option<String>> {
        self.take_text(jni_str!("takePlayerSyncAction"))
    }

    pub fn show_player_sync_menu(&self, data: &str) {
        let _ = self.with(|env, activity| {
            let data = env.new_string(data)?;
            env.call_method(
                activity,
                jni_str!("showPlayerSyncMenu"),
                jni_sig!((JString) -> ()),
                &[JValue::Object(&data)],
            )?;
            Ok(())
        });
    }

    fn take_text(&self, method: &jni::strings::JNIStr) -> Result<Option<String>> {
        self.with(|env, activity| {
            let result = env
                .call_method(activity, method, jni_sig!(() -> JString), &[])?
                .l()?;
            if result.is_null() {
                return Ok(None);
            }
            let result = env.cast_local::<JString>(result)?;
            Ok(Some(result.mutf8_chars(env)?.to_str().into_owned()))
        })
    }

    pub fn take_back(&self) -> Result<bool> {
        self.with(|env, activity| {
            env.call_method(activity, jni_str!("takeBack"), jni_sig!(() -> bool), &[])?
                .z()
        })
    }

    pub fn take_page_refresh(&self) -> Result<bool> {
        self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("takePageRefresh"),
                jni_sig!(() -> bool),
                &[],
            )?
            .z()
        })
    }

    pub fn copy_media_link(&self, text: &str) -> Result<()> {
        self.with(|env, activity| {
            let text = env.new_string(text)?;
            env.call_method(
                activity,
                jni_str!("copyMediaLink"),
                jni_sig!((JString) -> ()),
                &[JValue::Object(&text)],
            )?;
            Ok(())
        })
    }

    pub fn pick_asset(&self, image: bool) -> Result<()> {
        self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("pickAsset"),
                jni_sig!((bool, i32) -> ()),
                &[
                    JValue::Bool(image),
                    JValue::Int(crate::jellyfin::assets::MAX_ASSET_BYTES as i32),
                ],
            )?;
            Ok(())
        })
    }

    pub fn take_asset(&self) -> Result<Option<Option<super::file_picker::SelectedFile>>> {
        self.with(|env, activity| {
            let result = env
                .call_method(
                    activity,
                    jni_str!("takeAsset"),
                    jni_sig!(() -> [JObject]),
                    &[],
                )?
                .l()?;
            if result.is_null() {
                return Ok(None);
            }
            let row = env.cast_local::<JObjectArray<JObject>>(result)?;
            let error = row.get_element(env, 2)?;
            if !error.is_null() {
                let error = env.cast_local::<JString>(error)?;
                return Ok(Some(Err(anyhow::anyhow!("{}", error.try_to_string(env)?))));
            }
            let name = row.get_element(env, 0)?;
            if name.is_null() {
                return Ok(Some(Ok(None)));
            }
            let name = env.cast_local::<JString>(name)?.try_to_string(env)?;
            let data = row.get_element(env, 1)?;
            let bytes = env.convert_byte_array(&env.cast_local::<JByteArray>(data)?)?;
            Ok(Some(Ok(Some(super::file_picker::SelectedFile {
                name,
                bytes,
            }))))
        })?
        .transpose()
    }

    pub fn save_media(&self, url: &str, authorization: &str, filename: &str) -> Result<()> {
        self.with(|env, activity| {
            let url = env.new_string(url)?;
            let authorization = env.new_string(authorization)?;
            let filename = env.new_string(filename)?;
            env.call_method(
                activity,
                jni_str!("saveMedia"),
                jni_sig!((JString, JString, JString) -> ()),
                &[
                    JValue::Object(&url),
                    JValue::Object(&authorization),
                    JValue::Object(&filename),
                ],
            )?;
            Ok(())
        })
    }

    pub fn take_playback_intent(&self) -> Result<Option<PlaybackIntent>> {
        self.with(|env, activity| {
            let value = env
                .call_method(
                    activity,
                    jni_str!("takePlaybackIntent"),
                    jni_sig!(() -> [i64]),
                    &[],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            let value = env.cast_local::<JLongArray>(value)?;
            let mut intent = [0; 2];
            value.get_region(env, 0, &mut intent)?;
            Ok(match intent {
                [1, pause] => Some(PlaybackIntent::Pause(pause != 0)),
                [2, position] => Some(PlaybackIntent::Seek(position)),
                [3, _] => Some(PlaybackIntent::Next),
                [4, _] => Some(PlaybackIntent::Previous),
                [5, _] => Some(PlaybackIntent::Stop),
                _ => None,
            })
        })
    }

    pub fn take_quality_change(&self) -> Option<(Quality, (i64, i64, i64))> {
        self.with(|env, activity| {
            let value = env
                .call_method(
                    activity,
                    jni_str!("takeQualityChange"),
                    jni_sig!(() -> [i64]),
                    &[],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            let value = env.cast_local::<JLongArray>(value)?;
            let mut selection = [0; 4];
            value.get_region(env, 0, &mut selection)?;
            let [key, quality, audio, subtitle] = selection;
            Ok(u32::try_from(quality)
                .ok()
                .and_then(Quality::from_id)
                .map(|quality| (quality, (key, audio, subtitle))))
        })
        .ok()
        .flatten()
    }

    pub fn set_track_availability(&self, previous: bool, next: bool) {
        let _ = self.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("setTrackAvailability"),
                jni_sig!((bool, bool) -> ()),
                &[JValue::Bool(previous), JValue::Bool(next)],
            )?;
            Ok(())
        });
    }

    pub fn take_player_queue_action(&self) -> Result<Option<[i64; 3]>> {
        self.with(|env, activity| {
            let value = env
                .call_method(
                    activity,
                    jni_str!("takePlayerQueueAction"),
                    jni_sig!(() -> [i64]),
                    &[],
                )?
                .l()?;
            if value.is_null() {
                return Ok(None);
            }
            let value = env.cast_local::<JLongArray>(value)?;
            let mut action = [0; 3];
            value.get_region(env, 0, &mut action)?;
            Ok(Some(action))
        })
    }

    pub fn show_player_queue_menu(&self, payload: &str) {
        let _ = self.with(|env, activity| {
            let payload = env.new_string(payload)?;
            env.call_method(
                activity,
                jni_str!("showPlayerQueueMenu"),
                jni_sig!((JString) -> ()),
                &[JValue::Object(&payload)],
            )?;
            Ok(())
        });
    }

    pub fn finish(&self) {
        let _ = self.with(|env, activity| {
            env.call_method(activity, jni_str!("finishHost"), jni_sig!(() -> ()), &[])?;
            Ok(())
        });
    }
}

extern "system" fn checkpoint_playback(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    key: i64,
    position: i64,
    paused: jni::sys::jboolean,
) {
    if !crate::app::offline::record_position(key, position, true) {
        crate::playback::checkpoint(key, position, paused);
    }
}

extern "system" fn control_origin<'local>(
    mut env: EnvUnowned<'local>,
    _: JClass<'local>,
    address: JString<'local>,
) -> JString<'local> {
    env.with_env(|env| -> errors::Result<_> {
        let address = address.mutf8_chars(env)?.to_str().into_owned();
        match crate::control::origin(&address) {
            Ok(url) => env.new_string(url.origin().ascii_serialization()),
            Err(error) => {
                env.throw_new(
                    jni_str!("java/lang/IllegalArgumentException"),
                    JNIString::new(error.to_string()),
                )?;
                Ok(JString::null())
            }
        }
    })
    .resolve::<errors::ThrowRuntimeExAndDefault>()
}

extern "system" fn send_feedback<'local>(
    mut env: EnvUnowned<'local>,
    _: JClass<'local>,
    address: JString<'local>,
    payload: JString<'local>,
) -> i64 {
    env.with_env(|env| -> errors::Result<_> {
        let address = address.mutf8_chars(env)?.to_str().into_owned();
        let payload = payload.mutf8_chars(env)?.to_str().into_owned();
        let send = || -> Result<i64> {
            let origin = crate::control::origin(&address)?;
            let report = serde_json::from_str(&payload)?;
            Ok(i64::try_from(crate::control::send_report(
                &origin, report,
            )?)?)
        };
        match send() {
            Ok(id) => Ok(id),
            Err(error) => {
                env.throw_new(
                    jni_str!("java/io/IOException"),
                    JNIString::new(format!("{error:#}")),
                )?;
                Ok(0)
            }
        }
    })
    .resolve::<errors::ThrowRuntimeExAndDefault>()
}

pub struct Player(Host, i64, i64);

fn media_subtitle(item: &Item) -> String {
    let label = match item.kind {
        ItemKind::Episode => item.series_name.as_ref().map(|series| {
            match (item.parent_index_number, item.index_number) {
                (Some(season), Some(episode)) => format!("{series} · S{season} E{episode}"),
                _ => series.clone(),
            }
        }),
        ItemKind::Movie => item.production_year.map(|year| year.to_string()),
        ItemKind::Audio | ItemKind::AudioBook | ItemKind::MusicVideo => item
            .artists
            .as_ref()
            .filter(|artists| !artists.is_empty())
            .map(|artists| artists.join(", "))
            .or_else(|| item.album.clone()),
        ItemKind::Program | ItemKind::TvChannel => item.channel_name.clone(),
        _ => None,
    };
    label
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| crate::APP_NAME.into())
}

impl Player {
    pub fn detach_sync(&self) {
        let _ = self.0.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("detachSyncPlayer"),
                jni_sig!((i64) -> ()),
                &[JValue::Long(self.1)],
            )?;
            Ok(())
        });
    }

    pub fn show(
        host: &Host,
        client: &Client,
        cache: Option<&Arc<Cache>>,
        item: &Item,
        start_ms: i64,
        sync: bool,
    ) -> Result<Self> {
        let player = Self::open(host, item, start_ms, sync, false)?;
        let key = player.1;
        let audio_only = item.kind.audio();
        if let Some(image) = item.image(!audio_only, false) {
            let (host, client) = (host.clone(), client.clone());
            let cache = cache.cloned();
            let inherited = item.image(!audio_only, true);
            let poster = item.image(false, false);
            std::thread::spawn(move || {
                let cached = cache.as_ref().and_then(|cache| {
                    [Some(&image), inherited.as_ref(), poster.as_ref()]
                        .into_iter()
                        .flatten()
                        .find_map(|image| cache.load_artwork(image))
                });
                let bytes = cached.or_else(|| {
                    let bytes = client.artwork(&image).ok()?;
                    if let Some(cache) = &cache {
                        cache.save_artwork(&image, &bytes);
                    }
                    Some(bytes)
                });
                if let Some(bytes) = bytes {
                    Self::set_artwork(&host, key, &bytes);
                }
            });
        }
        Ok(player)
    }

    fn open(host: &Host, item: &Item, start_ms: i64, sync: bool, local: bool) -> Result<Self> {
        use std::sync::atomic::{AtomicI64, Ordering};
        static NEXT_KEY: AtomicI64 = AtomicI64::new(1);
        let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
        host.with(|env, activity| {
            let title = env.new_string(item.playback_title())?;
            let card_title = env.new_string(item.title())?;
            let subtitle = env.new_string(media_subtitle(item))?;
            env.call_method(
                activity,
                jni_str!("openPlayer"),
                jni_sig!((JString, JString, JString, i64, bool, i64, bool, bool) -> ()),
                &[
                    JValue::Object(&title),
                    JValue::Object(&card_title),
                    JValue::Object(&subtitle),
                    JValue::Long(start_ms),
                    JValue::Bool(item.kind.audio()),
                    JValue::Long(key),
                    JValue::Bool(sync),
                    JValue::Bool(local),
                ],
            )?;
            Ok(())
        })?;
        Ok(Self(host.clone(), key, 0))
    }

    pub(crate) fn show_download(
        host: &Host,
        item: &Item,
        url: &str,
        options: &str,
        artwork: Option<&[u8]>,
        start_ms: i64,
    ) -> Result<Self> {
        let player = Self::open(host, item, start_ms, false, true)?;
        if let Some(artwork) = artwork {
            Self::set_artwork(host, player.1, artwork);
        }
        if let Err(error) =
            player.load_media(url, options, r#"[["Playback","Downloaded video"]]"#, None)
        {
            player.stop();
            return Err(error);
        }
        Ok(player)
    }

    fn set_artwork(host: &Host, key: i64, bytes: &[u8]) {
        let _ = host.with(|env, activity| {
            let art = env.byte_array_from_slice(bytes)?;
            env.call_method(
                activity,
                jni_str!("setPlayerArtwork"),
                jni_sig!((i64, [i8]) -> ()),
                &[JValue::Long(key), JValue::Object(&art)],
            )?;
            Ok(())
        });
    }

    pub fn host(&self) -> Host {
        self.0.clone()
    }

    pub fn load(&self, stream: &Stream) -> Result<()> {
        self.load_stream(stream, None)
    }

    pub fn replace(&mut self, stream: &Stream, position: PlaybackPosition) -> Result<()> {
        self.2 += 1;
        self.load_stream(stream, Some(position))
    }

    fn load_stream(&self, stream: &Stream, position: Option<PlaybackPosition>) -> Result<()> {
        let details = serde_json::to_string(&stream.details)?;
        let options = stream
            .media3_options
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        self.load_media(stream.url.as_str(), &options, &details, position)
    }

    fn load_media(
        &self,
        url: &str,
        options: &str,
        details: &str,
        position: Option<PlaybackPosition>,
    ) -> Result<()> {
        self.0.with(|env, activity| {
            let url = env.new_string(url)?;
            let options = env.new_string(options)?;
            let details = env.new_string(details)?;
            env.call_method(
                activity,
                jni_str!("loadPlayer"),
                jni_sig!((JString, JString, JString, i64, i64, i64, bool) -> ()),
                &[
                    JValue::Object(&url),
                    JValue::Object(&options),
                    JValue::Object(&details),
                    JValue::Long(self.1),
                    JValue::Long(self.2),
                    JValue::Long(position.map_or(-1, |position| position.millis)),
                    JValue::Bool(position.is_some_and(|position| position.paused)),
                ],
            )?;
            Ok(())
        })
    }

    pub fn checkpoint_key(&self) -> i64 {
        self.1
    }

    pub(crate) fn set_timeline(&self, timeline: &crate::jellyfin::timeline::Timeline) {
        let Ok(data) = serde_json::to_string(&serde_json::json!({
            "chapters": timeline.chapters,
            "tiles": timeline.tiles,
        })) else {
            return;
        };
        let _ = self.0.with(|env, activity| {
            let data = env.new_string(&data)?;
            env.call_method(
                activity,
                jni_str!("setPlayerTimeline"),
                jni_sig!((i64, i64, JString) -> ()),
                &[
                    JValue::Long(self.1),
                    JValue::Long(self.2),
                    JValue::Object(&data),
                ],
            )?;
            Ok(())
        });
    }

    pub(crate) fn set_segment(
        &self,
        prompt: Option<crate::jellyfin::segments::Segment>,
        automatic: Option<crate::jellyfin::segments::Segment>,
    ) {
        let segment = automatic.or(prompt);
        let _ = self.0.with(|env, activity| {
            let label = env.new_string(segment.map_or("", |segment| segment.kind.skip_label()))?;
            env.call_method(
                activity,
                jni_str!("setPlayerSegment"),
                jni_sig!((i64, i64, JString, i64, i64, bool) -> ()),
                &[
                    JValue::Long(self.1),
                    JValue::Long(self.2),
                    JValue::Object(&label),
                    JValue::Long(segment.map_or(0, |segment| segment.start)),
                    JValue::Long(segment.map_or(0, |segment| segment.end)),
                    JValue::Bool(automatic.is_some()),
                ],
            )?;
            Ok(())
        });
    }

    pub fn set_quality(&self, stream: &Stream, quality: Quality, enabled: bool) {
        let options = stream
            .quality_options
            .iter()
            .filter(|_| enabled)
            .map(|quality| (quality.id(), quality.label()))
            .collect::<Vec<_>>();
        let Ok(options) = serde_json::to_string(&options) else {
            return;
        };
        let _ = self.0.with(|env, activity| {
            let options = env.new_string(options)?;
            env.call_method(
                activity,
                jni_str!("setPlayerQuality"),
                jni_sig!((i64, JString, i32) -> ()),
                &[
                    JValue::Long(self.1),
                    JValue::Object(&options),
                    JValue::Int(quality.id() as i32),
                ],
            )?;
            Ok(())
        });
    }

    fn snapshot(&self) -> Result<[i64; 5]> {
        self.0.with(|env, activity| {
            let value = env
                .call_method(
                    activity,
                    jni_str!("playbackStatus"),
                    jni_sig!((i64, i64) -> [i64]),
                    &[JValue::Long(self.1), JValue::Long(self.2)],
                )?
                .l()?;
            let value = env.cast_local::<JLongArray>(value)?;
            let mut status = [0; 5];
            value.get_region(env, 0, &mut status)?;
            Ok(status)
        })
    }

    pub fn quality_position(&self, fallback: PlaybackPosition) -> PlaybackPosition {
        match self.snapshot() {
            Ok([2, millis, _, _, paused]) => PlaybackPosition {
                millis,
                paused: paused != 0,
            },
            _ => fallback,
        }
    }

    pub fn remote_transport(&self, intent: PlaybackIntent) {
        let (command, value) = match intent {
            PlaybackIntent::Pause(true) => (0, 0),
            PlaybackIntent::Pause(false) => (1, 0),
            PlaybackIntent::Seek(position) => (2, position),
            _ => return,
        };
        let _ = self.0.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("remoteTransport"),
                jni_sig!((i64, i64, i32, i64) -> ()),
                &[
                    JValue::Long(self.1),
                    JValue::Long(self.2),
                    JValue::Int(command),
                    JValue::Long(value),
                ],
            )?;
            Ok(())
        });
    }

    pub fn status(&self) -> PlayerStatus {
        match self.snapshot() {
            Ok([1, ..]) => PlayerStatus::Loading,
            Ok([2, millis, paused, buffering, _]) => PlayerStatus::Playing {
                position: PlaybackPosition {
                    millis,
                    paused: paused != 0,
                },
                buffering: buffering != 0,
            },
            Ok([status, millis, paused, code, _]) => PlayerStatus::Finished {
                position: PlaybackPosition {
                    millis,
                    paused: paused != 0,
                },
                completed: status == 4,
                error: (status == 5).then(|| {
                    self.failure_details().unwrap_or_else(|| {
                        format!("Android could not play this video (error {code})")
                    })
                }),
            },
            Err(error) => PlayerStatus::Finished {
                position: PlaybackPosition {
                    millis: -1,
                    paused: true,
                },
                completed: false,
                error: Some(error.to_string()),
            },
        }
    }

    fn failure_details(&self) -> Option<String> {
        self.0
            .with(|env, activity| {
                let value = env
                    .call_method(
                        activity,
                        jni_str!("playbackFailure"),
                        jni_sig!((i64) -> JString),
                        &[JValue::Long(self.1)],
                    )?
                    .l()?;
                if value.is_null() {
                    return Ok(None);
                }
                let value = env.cast_local::<JString>(value)?;
                Ok(Some(value.try_to_string(env)?))
            })
            .ok()
            .flatten()
    }

    pub fn sync_control(&self, paused: Option<bool>, position: Option<i64>) {
        let _ = self.0.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("syncControl"),
                jni_sig!((i64, i32, i64) -> ()),
                &[
                    JValue::Long(self.1),
                    JValue::Int(paused.map_or(-1, i32::from)),
                    JValue::Long(position.unwrap_or(-1)),
                ],
            )?;
            Ok(())
        });
    }

    pub fn stop(&self) {
        self.stop_with_transition(false);
    }

    pub fn stop_with_transition(&self, transition: bool) {
        let _ = self.0.with(|env, activity| {
            env.call_method(
                activity,
                jni_str!("closePlayer"),
                jni_sig!((i64, bool) -> ()),
                &[JValue::Long(self.1), JValue::Bool(transition)],
            )?;
            Ok(())
        });
    }
}
