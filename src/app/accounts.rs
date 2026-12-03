use super::{App, Handoff, Session, SignIn, SignInJob, flow_qa, home};
#[cfg(target_os = "android")]
use crate::platform::StartupCheckpoint;
use crate::{jellyfin::Client, job::Job};
use anyhow::Result;
use eframe::egui;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Default, Deserialize)]
pub(super) struct Legacy {
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub username: String,
    pub access_token: Option<String>,
    #[cfg(target_os = "android")]
    pub download_owner: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Directory {
    servers: Vec<Server>,
    current: Option<Uuid>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Server {
    pub address: String,
    id: Option<String>,
    name: Option<String>,
    profiles: Vec<Profile>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Profile {
    pub key: Uuid,
    pub name: String,
    pub token: Option<String>,
    user_id: Option<String>,
    #[cfg(target_os = "android")]
    pub download_owner: Option<String>,
}

pub(super) enum Action {
    Select(Uuid),
    Add { address: String },
    Forget(Uuid),
    RemoveServer(usize),
    Close,
}

impl Directory {
    pub fn migrate(&mut self, legacy: Legacy) {
        if !self.servers.is_empty() {
            return;
        }
        let Ok(address) = crate::jellyfin::server_url(&legacy.server) else {
            return;
        };
        let mut server = Server {
            address: address.to_string(),
            id: None,
            name: None,
            profiles: Vec::new(),
        };
        if !legacy.username.is_empty() || legacy.access_token.is_some() {
            let key = Uuid::new_v4();
            server.profiles.push(Profile {
                key,
                name: legacy.username,
                token: legacy.access_token,
                user_id: None,
                #[cfg(target_os = "android")]
                download_owner: legacy.download_owner,
            });
            self.current = Some(key);
        }
        self.servers.push(server);
    }

    pub fn current(&self) -> Option<(Uuid, &Server, &Profile)> {
        let key = self.current?;
        let (server, profile) = self.find(key)?;
        Some((key, server, profile))
    }

    pub fn find(&self, key: Uuid) -> Option<(&Server, &Profile)> {
        self.servers.iter().find_map(|server| {
            server
                .profiles
                .iter()
                .find(|p| p.key == key)
                .map(|p| (server, p))
        })
    }

    pub fn has_servers(&self) -> bool {
        !self.servers.is_empty()
    }

    pub fn login_hint(&self) -> (&str, &str) {
        if let Some((_, server, profile)) = self.current() {
            return (&server.address, &profile.name);
        }
        self.servers
            .first()
            .map_or(("", ""), |server| (server.address.as_str(), ""))
    }

    pub fn remember(&mut self, client: &Client, name: String, restored: Option<Uuid>) {
        let address = client.server().as_str();
        let server_id = client.server_id();
        let existing = self.servers.iter().position(|server| {
            server.profiles.iter().any(|p| Some(p.key) == restored)
                || server.address == address
                    && match (server.id.as_deref(), server_id) {
                        (Some(saved), Some(current)) => same_id(saved, current),
                        (None, _) => true,
                        (_, None) => false,
                    }
        });
        let mut server = existing.map_or_else(
            || Server {
                address: address.to_owned(),
                id: None,
                name: None,
                profiles: Vec::new(),
            },
            |index| self.servers.remove(index),
        );
        server.address = address.to_owned();
        server.id = server_id.map(str::to_owned).or(server.id);
        let existing = server.profiles.iter().position(|p| {
            Some(p.key) == restored
                || p.user_id
                    .as_deref()
                    .is_some_and(|saved| same_id(saved, client.user_id()))
                || p.user_id.is_none() && p.name.eq_ignore_ascii_case(&name)
        });
        let key = existing.map_or_else(Uuid::new_v4, |index| server.profiles.remove(index).key);
        server.profiles.insert(
            0,
            Profile {
                key,
                name,
                token: Some(client.access_token().to_owned()),
                user_id: Some(client.user_id().to_owned()),
                #[cfg(target_os = "android")]
                download_owner: Some(client.download_owner()),
            },
        );
        self.servers.insert(0, server);
        self.current = Some(key);
    }

    pub fn preferred_server_name(&mut self, name: &str) -> bool {
        let Some(key) = self.current else {
            return false;
        };
        let Some(server) = self
            .servers
            .iter_mut()
            .find(|server| server.profiles.iter().any(|p| p.key == key))
        else {
            return false;
        };
        if server.name.as_deref() == Some(name) {
            return false;
        }
        server.name = Some(name.to_owned());
        true
    }

    pub fn clear_token(&mut self, key: Uuid) {
        for server in &mut self.servers {
            if let Some(profile) = server.profiles.iter_mut().find(|p| p.key == key) {
                profile.token = None;
                #[cfg(target_os = "android")]
                {
                    profile.download_owner = None;
                }
                break;
            }
        }
    }

    // Forgetting is only available for profiles other than the current one.
    pub fn forget(&mut self, key: Uuid) -> Option<(String, Profile)> {
        for server in &mut self.servers {
            if let Some(index) = server.profiles.iter().position(|p| p.key == key) {
                if self.current == Some(key) && server.profiles[index].token.is_some() {
                    return None;
                }
                if self.current == Some(key) {
                    self.current = None;
                }
                return Some((server.address.clone(), server.profiles.remove(index)));
            }
        }
        None
    }

    pub fn remove_server(&mut self, index: usize) -> Vec<(String, Profile)> {
        let Some(server) = self.servers.get(index) else {
            return Vec::new();
        };
        if server
            .profiles
            .iter()
            .any(|p| self.current == Some(p.key) && p.token.is_some())
        {
            return Vec::new();
        }
        let server = self.servers.remove(index);
        let address = server.address;
        server
            .profiles
            .into_iter()
            .map(|profile| {
                if self.current == Some(profile.key) {
                    self.current = None;
                }
                (address.clone(), profile)
            })
            .collect()
    }

    pub fn draw(
        &self,
        ctx: &egui::Context,
        current: Option<Uuid>,
        connecting: bool,
        message: Option<&str>,
    ) -> Option<Action> {
        let mut action = None;
        let modal = egui::Modal::new(egui::Id::new("saved-servers")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 32.0).clamp(0.0, 460.0));
            ui.horizontal(|ui| {
                ui.heading("Saved servers");
                if flow_qa::button(ui, "Close").clicked() {
                    action = Some(Action::Close);
                }
            });
            if let Some(message) = message {
                super::error_label(ui, message);
            }
            if connecting {
                ui.spinner();
            }
            ui.add_enabled_ui(!connecting, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(ui.ctx().screen_rect().height() * 0.56)
                    .show(ui, |ui| {
                        for (index, server) in self.servers.iter().enumerate() {
                            ui.push_id(index, |ui| {
                                ui.separator();
                                ui.strong(server.name.as_deref().unwrap_or(&server.address));
                                if server.name.is_some() {
                                    ui.small(&server.address);
                                }
                                let active = server
                                    .profiles
                                    .iter()
                                    .any(|p| self.current == Some(p.key) && p.token.is_some());
                                for profile in &server.profiles {
                                    ui.push_id(profile.key, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            if current == Some(profile.key) {
                                                ui.label(&profile.name);
                                                ui.weak("Current account");
                                            } else if flow_qa::button(ui, &profile.name).clicked() {
                                                action = Some(Action::Select(profile.key));
                                            }
                                            if profile.token.is_none() {
                                                ui.weak("Sign in required");
                                            }
                                            if !(self.current == Some(profile.key)
                                                && profile.token.is_some())
                                                && flow_qa::button(ui, "Forget account").clicked()
                                            {
                                                action = Some(Action::Forget(profile.key));
                                            }
                                        });
                                    });
                                }
                                ui.horizontal_wrapped(|ui| {
                                    if flow_qa::button(ui, "Add account").clicked() {
                                        action = Some(Action::Add {
                                            address: server.address.clone(),
                                        });
                                    }
                                    if !active && flow_qa::button(ui, "Remove server").clicked() {
                                        action = Some(Action::RemoveServer(index));
                                    }
                                });
                            });
                        }
                    });
                if flow_qa::button(ui, "Add server").clicked() {
                    action = Some(Action::Add {
                        address: String::new(),
                    });
                }
            });
        });
        if modal.should_close() {
            action = Some(Action::Close);
        }
        action
    }
}

impl Server {
    pub fn matches(&self, profile: &Profile, client: &Client) -> bool {
        #[cfg(target_os = "android")]
        if profile
            .download_owner
            .as_deref()
            .is_some_and(|owner| owner != client.download_owner())
        {
            return false;
        }
        self.id.as_deref().is_none_or(|saved| {
            client
                .server_id()
                .is_some_and(|actual| same_id(saved, actual))
        }) && profile
            .user_id
            .as_deref()
            .is_none_or(|saved| same_id(saved, client.user_id()))
    }
}

fn same_id(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
        || matches!((Uuid::parse_str(left), Uuid::parse_str(right)), (Ok(a), Ok(b)) if a == b)
}

impl App {
    pub(super) fn connect(
        &mut self,
        ctx: &egui::Context,
        server: String,
        username: String,
        password: String,
    ) {
        let server = server.trim().to_owned();
        let username = username.trim().to_owned();
        if server.is_empty() || username.is_empty() {
            self.message = Some("Enter your server address and username".into());
            return;
        }
        self.login.server.clone_from(&server);
        self.login.username.clone_from(&username);
        let id = self.settings.device_id;
        self.begin_sign_in(ctx, move || {
            Client::sign_in(&server, &username, &password, id)
        });
    }

    pub(super) fn begin_sign_in(
        &mut self,
        ctx: &egui::Context,
        authenticate: impl FnOnce() -> Result<(Client, String)> + Send + 'static,
    ) {
        if self.sign_in.is_some() || self.revoking.is_some() {
            return;
        }
        let cache_root = self.cache_root.clone();
        self.message = None;
        #[cfg(target_os = "android")]
        let journal = self.host.journal().cloned();
        self.sign_in = Some(SignInJob {
            restore: None,
            work: Job::start(ctx, move || {
                let (client, username) = authenticate()?;
                #[cfg(target_os = "android")]
                if let Some(journal) = journal {
                    journal.recover(&client);
                }
                let startup = home::Startup::load(cache_root.as_deref(), &client);
                Ok(Some(SignIn {
                    client,
                    username,
                    startup,
                }))
            }),
        });
    }

    pub(super) fn has_saved_session(&self) -> bool {
        self.settings
            .accounts
            .current()
            .is_some_and(|(_, _, profile)| profile.token.is_some())
    }

    pub(super) fn restore(&mut self, ctx: &egui::Context) {
        let Some((key, _, _)) = self
            .settings
            .accounts
            .current()
            .filter(|(_, _, p)| p.token.is_some())
        else {
            #[cfg(target_os = "android")]
            self.host.startup(StartupCheckpoint::NoSavedSession);
            return;
        };
        self.restore_profile(ctx, key);
    }

    fn restore_profile(&mut self, ctx: &egui::Context, key: Uuid) {
        if self.sign_in.is_some() || self.revoking.is_some() {
            return;
        }
        let Some((server, profile)) = self.settings.accounts.find(key) else {
            return;
        };
        let (server, profile) = (server.clone(), profile.clone());
        let Some(token) = profile.token.clone() else {
            self.open_credentials(server.address, profile.name);
            return;
        };
        let id = self.settings.device_id;
        let cache_root = self.cache_root.clone();
        #[cfg(target_os = "android")]
        let host = self.host.clone();
        self.message = None;
        self.show_credentials = false;
        self.sign_in = Some(SignInJob {
            restore: Some(key),
            work: Job::start(ctx, move || {
                #[cfg(target_os = "android")]
                host.startup(StartupCheckpoint::RestoreRequest);
                let restored = Client::restore(&server.address, token, id).map(|restored| {
                    restored.filter(|(client, _)| server.matches(&profile, client))
                });
                #[cfg(target_os = "android")]
                host.startup(match &restored {
                    Ok(Some(_)) => StartupCheckpoint::RestoreAccepted,
                    Ok(None) => StartupCheckpoint::RestoreRejected,
                    Err(_) => StartupCheckpoint::RestoreFailed,
                });
                let Some((client, name)) = restored? else {
                    return Ok(None);
                };
                let username = if name.is_empty() { profile.name } else { name };
                #[cfg(target_os = "android")]
                if let Some(journal) = host.journal() {
                    host.startup(StartupCheckpoint::PlaybackRecovery);
                    journal.recover(&client);
                    host.startup(StartupCheckpoint::PlaybackRecovered);
                }
                #[cfg(target_os = "android")]
                host.startup(StartupCheckpoint::HomeCacheReading);
                let startup = home::Startup::load(cache_root.as_deref(), &client);
                #[cfg(target_os = "android")]
                host.startup(StartupCheckpoint::HomeCacheRead);
                Ok(Some(SignIn {
                    client,
                    username,
                    startup,
                }))
            }),
        });
    }

    fn store_accounts(&mut self, accounts: Directory) -> Result<()> {
        let old = std::mem::replace(&mut self.settings.accounts, accounts);
        if self.settings_path.is_some()
            && let Err(error) = self.save_settings()
        {
            self.settings.accounts = old;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn poll_sign_in(&mut self, ctx: &egui::Context) {
        let Some(result) = self.sign_in.as_ref().and_then(|job| job.work.take()) else {
            return;
        };
        let restored = self.sign_in.take().unwrap().restore;
        match result {
            Ok(Some(sign_in)) => {
                let mut accounts = self.settings.accounts.clone();
                accounts.remember(&sign_in.client, sign_in.username.clone(), restored);
                if let Err(error) = self.store_accounts(accounts) {
                    self.message = Some(format!("Could not save the Jellyfin account: {error}"));
                    return;
                }
                self.begin_handoff(ctx, Some(sign_in), None);
            }
            Ok(None) => {
                let key = restored.expect("only a saved session can expire");
                let was_current = self
                    .settings
                    .accounts
                    .current()
                    .is_some_and(|(id, _, _)| id == key);
                self.settings.accounts.clear_token(key);
                self.message = Some(self.save_settings().err().map_or_else(
                    || "Your Jellyfin session expired. Sign in again.".to_owned(),
                    |error| {
                        format!(
                            "Your Jellyfin session expired. Could not save this change: {error}"
                        )
                    },
                ));
                if was_current && self.session.is_none() {
                    #[cfg(target_os = "android")]
                    self.downloads.retain_owner(None);
                }
            }
            Err(error) => self.message = Some(format!("{error:#}")),
        }
    }

    pub(super) fn begin_handoff(
        &mut self,
        ctx: &egui::Context,
        next: Option<SignIn>,
        sign_out: Option<Client>,
    ) {
        self.show_accounts = false;
        self.show_credentials = false;
        self.close_quick_connect();
        self.message = None;
        #[cfg(target_os = "android")]
        self.downloads.retain_owner(None);
        #[cfg(target_os = "linux")]
        self.host.media_keys.update(None);
        let leave = self.session.as_mut().and_then(|session| {
            session.preparing = None;
            let leave = session
                .syncplay
                .retire(ctx, &session.client, &mut session.playback);
            session.queue.stop(&mut session.playback);
            leave
        });
        self.handoff = Some(Handoff {
            next,
            sign_out,
            leave,
        });
        ctx.request_repaint();
    }

    pub(super) fn sign_out(&mut self, ctx: &egui::Context) {
        if self.sign_in.is_some() || self.revoking.is_some() {
            return;
        }
        let Some((id, server, profile)) = self.settings.accounts.current() else {
            return;
        };
        let saved = profile
            .token
            .clone()
            .map(|token| (server.address.clone(), token));
        let mut accounts = self.settings.accounts.clone();
        accounts.clear_token(id);
        if let Err(error) = self.store_accounts(accounts) {
            self.message = Some(format!("Could not clear the saved session: {error}"));
            return;
        }
        if let Some(client) = self.session.as_ref().map(|session| session.client.clone()) {
            self.begin_handoff(ctx, None, Some(client));
        } else {
            #[cfg(target_os = "android")]
            self.downloads.retain_owner(None);
            self.message = None;
            if let Some((address, token)) = saved {
                let device = self.settings.device_id;
                self.revoking = Some(Job::start(ctx, move || {
                    Client::revoke_saved(&address, token, device);
                    Ok(())
                }));
            }
        }
    }

    pub(super) fn poll_handoff(&mut self, ctx: &egui::Context) -> bool {
        let Some(handoff) = &mut self.handoff else {
            return false;
        };
        if let Some(session) = &mut self.session {
            session.playback.poll(
                ctx,
                &session.client,
                &self.host,
                session.segment_preferences,
                #[cfg(target_os = "android")]
                session.home.artwork_cache(),
                #[cfg(not(target_os = "android"))]
                self.settings.player,
            );
            if session.playback.busy() {
                return true;
            }
        }
        if let Some(leave) = &handoff.leave {
            if leave.take().is_none() {
                return true;
            }
            handoff.leave = None;
        }
        if let Some(client) = handoff.sign_out.take() {
            handoff.leave = Some(Job::start(ctx, move || {
                client.sign_out();
                Ok(())
            }));
            return true;
        }
        self.session = None;
        #[cfg(target_os = "android")]
        self.host.dismiss_player_transition();
        let handoff = self.handoff.take().unwrap();
        if let Some(SignIn {
            client,
            username,
            startup,
        }) = handoff.next
        {
            #[cfg(target_os = "android")]
            self.host.startup(StartupCheckpoint::SessionCreating);
            self.login.server = client.server().as_str().to_owned();
            self.login.username = username;
            let account = client.account_key();
            let next_up = self
                .settings
                .next_up
                .get(&account)
                .copied()
                .unwrap_or_default();
            let library_views = self
                .settings
                .library_views
                .get(&account)
                .cloned()
                .unwrap_or_default();
            let quality = self.settings.playback_quality(&account);
            let segments = self
                .settings
                .playback_segments
                .get(&account)
                .copied()
                .unwrap_or_default();
            self.session = Some(Session::new(
                ctx,
                client,
                next_up,
                library_views,
                startup,
                quality,
                segments,
            ));
            #[cfg(target_os = "android")]
            self.host.startup(StartupCheckpoint::SessionReady);
        }
        false
    }

    fn open_credentials(&mut self, server: String, username: String) {
        self.show_accounts = false;
        self.show_credentials = true;
        self.message = None;
        self.login.server = server;
        self.login.username = username;
        #[cfg(not(target_os = "android"))]
        self.login.password.clear();
        #[cfg(target_os = "android")]
        if let Err(error) = self
            .host
            .show_login(&self.login.server, &self.login.username)
        {
            self.message = Some(error.to_string());
        }
    }

    pub(super) fn draw_accounts(&mut self, ctx: &egui::Context) {
        if !self.show_accounts {
            return;
        }
        let current = self
            .session
            .as_ref()
            .and_then(|_| self.settings.accounts.current())
            .map(|(id, _, _)| id);
        let connecting = self.sign_in.is_some() || self.revoking.is_some();
        match self
            .settings
            .accounts
            .draw(ctx, current, connecting, self.message.as_deref())
        {
            Some(Action::Select(id)) => self.restore_profile(ctx, id),
            Some(Action::Add { address }) => self.open_credentials(address, String::new()),
            Some(Action::Forget(id)) => {
                let mut accounts = self.settings.accounts.clone();
                if let Some(profile) = accounts.forget(id) {
                    self.forget_accounts(ctx, accounts, vec![profile]);
                }
            }
            Some(Action::RemoveServer(index)) => {
                let mut accounts = self.settings.accounts.clone();
                let profiles = accounts.remove_server(index);
                self.forget_accounts(ctx, accounts, profiles);
            }
            Some(Action::Close) => self.close_accounts(),
            None => {}
        }
    }

    pub(super) fn close_accounts(&mut self) {
        if self
            .sign_in
            .as_ref()
            .is_some_and(|job| job.restore.is_some())
        {
            self.sign_in = None;
        }
        self.show_accounts = false;
        self.message = None;
    }

    fn forget_accounts(
        &mut self,
        ctx: &egui::Context,
        accounts: Directory,
        profiles: Vec<(String, Profile)>,
    ) {
        if let Err(error) = self.store_accounts(accounts) {
            self.message = Some(format!("Could not forget the Jellyfin account: {error}"));
            return;
        }
        let tokens: Vec<_> = profiles
            .into_iter()
            .filter_map(|(address, profile)| profile.token.map(|token| (address, token)))
            .collect();
        if !tokens.is_empty() {
            let device = self.settings.device_id;
            self.revoking = Some(Job::start(ctx, move || {
                for (address, token) in tokens {
                    Client::revoke_saved(&address, token, device);
                }
                Ok(())
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Settings;
    use serde_json::json;

    #[test]
    fn single_session_settings_migrate_to_one_profile_and_keep_playback_defaults() {
        let mut settings: Settings = serde_json::from_value(json!({
            "device_id": Uuid::nil(),
            "server": "first.example",
            "username": "Alice",
            "access_token": "old-token",
            "playback_quality": {"https://first.example/#alice-id": 720000},
        }))
        .unwrap();
        settings
            .accounts
            .migrate(std::mem::take(&mut settings.legacy));
        let (key, server, profile) = settings.accounts.current().unwrap();
        assert_eq!(server.address, "http://first.example/");
        assert_eq!(profile.name, "Alice");
        assert_eq!(profile.token.as_deref(), Some("old-token"));

        let written = serde_json::to_value(&settings).unwrap();
        assert!(written.get("access_token").is_none());
        assert!(written.get("server").is_none());
        assert_eq!(
            written["playback_quality"]["https://first.example/#alice-id"],
            720000
        );
        let restored: Settings = serde_json::from_value(written).unwrap();
        assert_eq!(restored.accounts.current().unwrap().0, key);
    }

    #[test]
    fn expiring_one_profile_preserves_other_viewers_and_server_connections() {
        let active = Uuid::new_v4();
        let expired = Uuid::new_v4();
        let remote = Uuid::new_v4();
        let mut directory: Directory = serde_json::from_value(json!({
            "current": active,
            "servers": [
                {"address": "https://first.example/", "profiles": [
                    {"key": active, "name": "Alice", "token": "alice"},
                    {"key": expired, "name": "Bob", "token": "expired"}
                ]},
                {"address": "https://second.example/", "profiles": [
                    {"key": remote, "name": "Bob", "token": "other-bob"}
                ]}
            ],
        }))
        .unwrap();
        directory.clear_token(expired);
        assert_eq!(directory.current().unwrap().0, active);
        assert!(directory.find(expired).unwrap().1.token.is_none());
        assert_eq!(
            directory.find(remote).unwrap().1.token.as_deref(),
            Some("other-bob")
        );
        assert!(directory.forget(active).is_none());
        let removed = directory.remove_server(1);
        assert_eq!(removed[0].0, "https://second.example/");
        assert!(directory.find(remote).is_none());
        assert_eq!(directory.current().unwrap().0, active);
    }
}
