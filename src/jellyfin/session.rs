//! This device's identity, the saved servers with their sign-ins, and the signed-in session
//! (AUTH-030, AUTH-040, AUTH-087, AUTH-112…AUTH-115, AUTH-160…AUTH-162).

use jellyfin_api::models::{DisplayPreferencesDto, PublicSystemInfo, UserDto, UserPolicy};
use jellyfin_api::{Client, DeviceInfo};

use super::connection::{self, Credentials, ServerInfo};
use super::tokens::TokenStore;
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

/// The servers as they are in the settings: without tokens.
fn list(storage: &Storage) -> Credentials {
    storage.get_typed(connection::CREDENTIALS_KEY).unwrap_or_default()
}

fn save_list(storage: &Storage, c: &Credentials) {
    let mut c = c.clone();
    c.servers.iter_mut().for_each(|s| s.access_token = None);
    storage.set_typed(connection::CREDENTIALS_KEY, &c);
}

fn keep_token(tokens: &dyn TokenStore, server: &ServerInfo) {
    let Some(token) = server.access_token.as_deref().filter(|t| !t.is_empty()) else { return };
    if let Err(e) = tokens.set(&server.id, token) {
        // Signed in all the same, until the program ends.
        log::warn!("the sign-in to {} could not be kept: {e:#}", server.name);
    }
}

/// The saved servers with their tokens.
pub fn load_credentials(storage: &Storage, tokens: &dyn TokenStore) -> Credentials {
    let mut c = list(storage);
    c.servers.iter_mut().for_each(|s| s.access_token = tokens.get(&s.id));
    c
}

pub fn save_credentials(storage: &Storage, tokens: &dyn TokenStore, c: &Credentials) {
    save_list(storage, c);
    c.servers.iter().for_each(|s| keep_token(tokens, s));
}

/// Merges a server into the saved ones and returns the merged record.
pub fn persist_server(storage: &Storage, tokens: &dyn TokenStore, server: ServerInfo) -> ServerInfo {
    let mut c = list(storage);
    let mut merged = c.add_or_update(server).clone();
    save_list(storage, &c);
    if merged.has_token() {
        keep_token(tokens, &merged);
    } else {
        merged.access_token = tokens.get(&merged.id);
    }
    merged
}

/// Forgets a server's token and user (signed out, or the token was refused).
pub fn clear_server_token(storage: &Storage, tokens: &dyn TokenStore, server_id: &str) {
    let mut c = list(storage);
    if let Some(s) = c.get_mut(server_id) {
        s.user_id = None;
    }
    save_list(storage, &c);
    tokens.remove(server_id);
}

/// Forgets a server altogether.
pub fn remove_server(storage: &Storage, tokens: &dyn TokenStore, server_id: &str) {
    let mut c = list(storage);
    c.remove(server_id);
    save_list(storage, &c);
    tokens.remove(server_id);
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
    let params = jellyfin_api::generated::api::GetDisplayPreferencesParams { user_id: Some(user_id), ..Default::default() };
    let display_prefs = client.get_display_preferences(DISPLAY_PREFERENCES_ID, CLIENT_ID, &params).await.unwrap_or_else(|e| {
        log::warn!("display preferences unavailable: {e}");
        DisplayPreferencesDto { custom_prefs: Some(Default::default()), ..Default::default() }
    });
    if let Err(e) = connection::report_capabilities(client).await {
        log::warn!("capabilities report failed: {e}");
    }
    Ok(SignedIn { user, display_prefs })
}

/// A user signed in to a server.
pub struct Session {
    pub server: ServerInfo,
    pub client: Client,
    pub user: UserDto,
    pub public_info: Option<PublicSystemInfo>,
    pub settings: UserSettings,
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
    use super::super::tokens::MemoryTokens;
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
        let (s, t) = (Storage::in_memory(), MemoryTokens::default());
        persist_server(&s, &t, server("x", Some("secret")));
        assert!(!s.get_string(connection::CREDENTIALS_KEY).unwrap().contains("secret"));
        assert_eq!(load_credentials(&s, &t).get("x").unwrap().access_token.as_deref(), Some("secret"));
        clear_server_token(&s, &t, "x");
        assert_eq!(t.get("x"), None);
        let left = load_credentials(&s, &t);
        assert_eq!((left.get("x").unwrap().name.as_str(), left.get("x").unwrap().user_id.as_deref()), ("Den", None));
    }

    #[test]
    fn news_of_a_server_keeps_its_sign_in() {
        let (s, t) = (Storage::in_memory(), MemoryTokens::default());
        persist_server(&s, &t, server("x", Some("secret")));
        let merged = persist_server(&s, &t, ServerInfo { local_address: Some("http://10.0.0.2:8096".into()), ..server("x", None) });
        assert_eq!((merged.access_token.as_deref(), merged.user_id.as_deref()), (Some("secret"), Some("u")));
    }

    #[test]
    fn a_forgotten_server_leaves_nothing() {
        let (s, t) = (Storage::in_memory(), MemoryTokens::default());
        persist_server(&s, &t, server("x", Some("one")));
        persist_server(&s, &t, server("y", Some("two")));
        remove_server(&s, &t, "x");
        assert_eq!((t.get("x"), t.get("y").as_deref()), (None, Some("two")));
        assert_eq!(load_credentials(&s, &t).servers.len(), 1);
    }

    /// A keychain that refuses must not undo the sign-in.
    #[test]
    fn a_token_that_cannot_be_kept_is_still_used() {
        struct Refuses;
        impl TokenStore for Refuses {
            fn get(&self, _: &str) -> Option<String> {
                None
            }
            fn set(&self, _: &str, _: &str) -> anyhow::Result<()> {
                anyhow::bail!("locked")
            }
            fn remove(&self, _: &str) {}
        }
        assert_eq!(persist_server(&Storage::in_memory(), &Refuses, server("x", Some("secret"))).access_token.as_deref(), Some("secret"));
    }
}
