//! This device's identity, the saved servers and the signed-in session (AUTH-030, AUTH-040,
//! AUTH-087, AUTH-112…AUTH-115, AUTH-160…AUTH-162).

use std::time::Duration;

use jellyfin_api::generated::api::{GetDisplayPreferencesParams, UpdateDisplayPreferencesParams};
use jellyfin_api::models::{DisplayPreferencesDto, PublicSystemInfo, UserDto, UserPolicy};
use jellyfin_api::{Client, DeviceInfo};

use super::connection::{self, Credentials, ServerInfo};
use super::live::Live;
use super::marks::Marks;
use super::spoilers::Revealed;
use crate::runtime;
use crate::settings::storage::Storage;
use crate::settings::user::{CLIENT_ID, DISPLAY_PREFERENCES_ID, UserSettings};

/// Storage key of the stable device id (AUTH-161).
pub const DEVICE_ID_KEY: &str = "_deviceId2";

/// The computer's name, or `otherwise` where it has none.
pub fn computer_name(otherwise: &str) -> String {
    let named = |s: String| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .and_then(named)
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok().and_then(named))
        .unwrap_or_else(|| otherwise.to_owned())
}

/// Stable device id: made once and never changed (AUTH-161).
pub fn device_id(storage: &Storage) -> String {
    if let Some(id) = storage.get_string(DEVICE_ID_KEY).filter(|s| !s.is_empty()) {
        return id;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    storage.set_string(DEVICE_ID_KEY, &id);
    id
}

/// What servers are told is asking them: the program, its version and this computer.
pub fn device_info(storage: &Storage, program: &str, version: &str) -> DeviceInfo {
    DeviceInfo { client: program.to_owned(), device: computer_name(program), device_id: device_id(storage), version: version.to_owned() }
}

/// The saved servers, without tokens: those are in a [`TokenStore`](super::tokens::TokenStore),
/// which may take its time, so nothing here waits for it.
pub fn saved_servers(storage: &Storage) -> Credentials {
    storage.get_typed(connection::CREDENTIALS_KEY).unwrap_or_default()
}

fn change_servers<T>(storage: &Storage, change: impl FnOnce(&mut Credentials) -> T) -> T {
    storage.change_typed(connection::CREDENTIALS_KEY, |c: &mut Credentials| {
        let result = change(c);
        c.servers.iter_mut().for_each(|s| s.access_token = None);
        result
    })
}

/// Merges a server into the saved ones and returns the merged record, without a token.
pub fn save_server(storage: &Storage, server: ServerInfo) -> ServerInfo {
    let merged = change_servers(storage, |c| c.add_or_update(server).clone());
    ServerInfo { access_token: None, ..merged }
}

/// Signed out of this server: it stays in the list.
pub fn forget_user(storage: &Storage, server_id: &str) {
    change_servers(storage, |c| c.get_mut(server_id).map(|s| s.user_id = None));
}

pub fn remove_server(storage: &Storage, server_id: &str) {
    change_servers(storage, |c| c.remove(server_id));
}

/// Another server answers at the address of `old_id` (AUTH-043). None: there is no such server.
pub fn replace_server(storage: &Storage, old_id: &str, new_id: &str) -> Option<ServerInfo> {
    change_servers(storage, |c| {
        c.replace_server_id(old_id, new_id);
        c.get(new_id).cloned()
    })
}

/// What is fetched after signing in (AUTH-113, AUTH-115).
#[derive(Clone)]
pub struct SignedIn {
    pub user: UserDto,
    pub display_prefs: DisplayPreferencesDto,
}

/// After signing in: the user, what they set, and what this program can do.
pub async fn complete_sign_in(client: &Client) -> jellyfin_api::Result<SignedIn> {
    let user = client.get_current_user().await?;
    let user_id = user.id.clone().unwrap_or_default();
    client.set_user_id(Some(user_id.clone()));
    let params = GetDisplayPreferencesParams { user_id: Some(user_id) };
    let display_prefs = client.get_display_preferences(DISPLAY_PREFERENCES_ID, CLIENT_ID, &params).await.unwrap_or_else(|e| {
        log::warn!("display preferences unavailable: {e}");
        DisplayPreferencesDto { custom_prefs: Some(Default::default()), ..Default::default() }
    });
    if let Err(e) = connection::report_capabilities(client).await {
        log::warn!("capabilities report failed: {e}");
    }
    Ok(SignedIn { user, display_prefs })
}

/// What this user sets is sent to the server, changes that come together at once (PREF-002).
pub fn send_changes(settings: &UserSettings, client: &Client) {
    let (pending, client) = (settings.pending(), client.clone());
    settings.on_save_requested(move || {
        let (pending, client) = (pending.clone(), client.clone());
        runtime::handle().spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let Some(dto) = pending.take() else { return };
            let params = UpdateDisplayPreferencesParams { user_id: client.user_id() };
            if let Err(e) = client.update_display_preferences(DISPLAY_PREFERENCES_ID, CLIENT_ID, &params, &dto).await {
                log::warn!("the display preferences could not be saved: {e}");
            }
        });
    });
}

/// A user signed in to a server.
pub struct Session {
    pub server: ServerInfo,
    pub client: Client,
    pub user: UserDto,
    pub public_info: Option<PublicSystemInfo>,
    pub settings: UserSettings,
    /// What the server tells by itself, as long as the session lasts.
    pub live: Live,
    /// Watched and favourite.
    pub marks: Marks,
    /// Hidden episodes that the user wants to see all the same.
    pub revealed: Revealed,
}

impl Session {
    pub fn user_id(&self) -> String {
        self.user.id.clone().unwrap_or_default()
    }
    pub fn policy(&self) -> Option<&UserPolicy> {
        self.user.policy.as_ref()
    }
    pub fn is_admin(&self) -> bool {
        self.policy().and_then(|p| p.is_administrator).unwrap_or(false)
    }
    pub fn server_version(&self) -> Option<(u32, u32, u32)> {
        self.public_info.as_ref().and_then(|i| i.version.as_deref()).and_then(connection::parse_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(id: &str, token: Option<&str>) -> ServerInfo {
        ServerInfo { id: id.into(), name: "Den".into(), user_id: token.map(|_| "u".into()), access_token: token.map(str::to_owned), ..Default::default() }
    }

    #[test]
    fn device_id_is_stable() {
        let s = Storage::in_memory();
        let a = device_id(&s);
        assert_eq!(a.len(), 32);
        assert_eq!(device_id(&s), a);
    }

    #[test]
    fn servers_are_told_the_program_and_the_computer() {
        let s = Storage::in_memory();
        let d = device_info(&s, "esseFiN", "1.2.3");
        assert_eq!((d.client.as_str(), d.version.as_str(), d.device_id), ("esseFiN", "1.2.3", device_id(&s)));
        assert!(!d.device.is_empty());
    }

    #[test]
    fn the_token_is_not_in_the_settings_file() {
        let s = Storage::in_memory();
        assert_eq!(save_server(&s, server("x", Some("secret"))).access_token, None);
        assert!(!s.get_string(connection::CREDENTIALS_KEY).unwrap().contains("secret"));
        assert_eq!(saved_servers(&s).get("x").unwrap().user_id.as_deref(), Some("u"));
    }

    #[test]
    fn signing_out_keeps_the_server() {
        let s = Storage::in_memory();
        save_server(&s, server("x", Some("secret")));
        forget_user(&s, "x");
        let left = saved_servers(&s);
        assert_eq!((left.get("x").unwrap().name.as_str(), left.get("x").unwrap().user_id.as_deref()), ("Den", None));
    }

    #[test]
    fn news_of_a_server_keeps_its_user() {
        let s = Storage::in_memory();
        save_server(&s, server("x", Some("secret")));
        let merged = save_server(&s, ServerInfo { local_address: Some("http://10.0.0.2:8096".into()), ..server("x", None) });
        assert_eq!((merged.local_address.as_deref(), merged.user_id.as_deref()), (Some("http://10.0.0.2:8096"), Some("u")));
    }

    #[test]
    fn a_forgotten_server_leaves_the_others() {
        let s = Storage::in_memory();
        save_server(&s, server("x", None));
        save_server(&s, server("y", None));
        remove_server(&s, "x");
        assert_eq!(saved_servers(&s).servers.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["y"]);
    }

    /// A search on the network may answer while somebody signs in.
    #[test]
    fn two_changes_at_once_are_both_kept() {
        let s = Storage::in_memory();
        std::thread::scope(|threads| {
            change_servers(&s, |c| {
                threads.spawn(|| save_server(&s, server("y", None)));
                std::thread::sleep(Duration::from_millis(50));
                c.add_or_update(server("x", None));
            });
        });
        let left = saved_servers(&s);
        assert!(left.get("x").is_some() && left.get("y").is_some(), "{left:?}");
    }

    #[test]
    fn a_server_with_a_new_id_has_to_be_signed_in_to_again() {
        let s = Storage::in_memory();
        save_server(&s, server("x", Some("secret")));
        let new = replace_server(&s, "x", "z").unwrap();
        assert_eq!((new.name.as_str(), new.user_id), ("Den", None));
        assert!(saved_servers(&s).get("x").is_none());
        assert_eq!(replace_server(&s, "gone", "w"), None);
    }
}
