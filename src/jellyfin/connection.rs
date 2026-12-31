//! Connection manager and credential store (AUTH-030…AUTH-046, AUTH-050…AUTH-052, AUTH-110…AUTH-124,
//! AUTH-160…AUTH-162).
//!
//! The pure parts (credential merging, ordering, address choice, version checks) are unit tested;
//! the async parts take a [`jellyfin_api::DeviceInfo`] and talk HTTP via `jellyfin_api::Client`.

use std::fmt;
use std::time::Duration;

use futures_util::stream::{FuturesOrdered, StreamExt};
use jellyfin_api::models::{AuthenticationResult, ClientCapabilitiesDto, GeneralCommandType, MediaType, PublicSystemInfo};
use jellyfin_api::{Client, DeviceInfo, without_secrets};
use serde::{Deserialize, Serialize};

use super::session::{SignedIn, complete_sign_in};

/// Minimum supported server version (`@jellyfin/sdk` MINIMUM_VERSION, AUTH-036).
pub const MINIMUM_SERVER_VERSION: (u32, u32, u32) = (10, 10, 0);
/// Per-address connection timeout (AUTH-035).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Storage key of the credential store (AUTH-030).
pub const CREDENTIALS_KEY: &str = "jellyfin_credentials";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(from = "i32", into = "i32")]
pub enum ConnectionMode {
    #[default]
    Local,
    Remote,
    Manual,
}

impl From<i32> for ConnectionMode {
    fn from(v: i32) -> Self {
        match v {
            1 => ConnectionMode::Remote,
            2 => ConnectionMode::Manual,
            _ => ConnectionMode::Local,
        }
    }
}
impl From<ConnectionMode> for i32 {
    fn from(m: ConnectionMode) -> i32 {
        match m {
            ConnectionMode::Local => 0,
            ConnectionMode::Remote => 1,
            ConnectionMode::Manual => 2,
        }
    }
}

/// A saved server (AUTH-030), serialised with the web client's field names.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ServerInfo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_connection_mode: Option<ConnectionMode>,
    #[serde(default)]
    pub date_last_accessed: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_link_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_server_id: Option<String>,
    #[serde(default, rename = "manualAddressOnly", skip_serializing_if = "std::ops::Not::not")]
    pub manual_address_only: bool,
}

/// Of its tokens it says only that they are there.
impl fmt::Debug for ServerInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let there = |token: &Option<String>| token.as_ref().map(|_| "…");
        f.debug_struct("ServerInfo")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("local_address", &self.local_address)
            .field("manual_address", &self.manual_address)
            .field("remote_address", &self.remote_address)
            .field("last_connection_mode", &self.last_connection_mode)
            .field("date_last_accessed", &self.date_last_accessed)
            .field("user_id", &self.user_id)
            .field("access_token", &there(&self.access_token))
            .field("exchange_token", &there(&self.exchange_token))
            .field("user_link_type", &self.user_link_type)
            .field("connect_server_id", &self.connect_server_id)
            .field("manual_address_only", &self.manual_address_only)
            .finish()
    }
}

impl ServerInfo {
    /// Address for the last successful connection mode, else Manual → Local → Remote (AUTH-033).
    pub fn address(&self) -> Option<&str> {
        fn pick(a: &Option<String>) -> Option<&str> {
            a.as_deref().filter(|s| !s.is_empty())
        }
        let by_mode = match self.last_connection_mode {
            Some(ConnectionMode::Local) => pick(&self.local_address),
            Some(ConnectionMode::Manual) => pick(&self.manual_address),
            Some(ConnectionMode::Remote) => pick(&self.remote_address),
            None => None,
        };
        by_mode.or_else(|| pick(&self.manual_address)).or_else(|| pick(&self.local_address)).or_else(|| pick(&self.remote_address))
    }

    /// The address a Select Server tile shows: the one the user entered, else the LAN / remote
    /// one. Unlike [`Self::address`] it does not follow `last_connection_mode`, which LAN
    /// discovery switches to `Local` a moment after the page has drawn (the tile's text would
    /// change in place).
    pub fn display_address(&self) -> Option<&str> {
        [&self.manual_address, &self.local_address, &self.remote_address].into_iter().find_map(|a| a.as_deref().filter(|s| !s.is_empty()))
    }

    pub fn has_token(&self) -> bool {
        self.access_token.as_deref().is_some_and(|t| !t.is_empty())
    }
}

/// The credential store (`{ Servers: [...] }`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Credentials {
    #[serde(rename = "Servers", default)]
    pub servers: Vec<ServerInfo>,
}

impl Credentials {
    /// Merge a server into the list (AUTH-031). Servers without an id are ignored.
    pub fn add_or_update(&mut self, s: ServerInfo) -> &ServerInfo {
        if s.id.is_empty() {
            log::warn!("add_or_update: server without id ignored");
        }
        if let Some(pos) = self.servers.iter().position(|e| !s.id.is_empty() && e.id == s.id) {
            let e = &mut self.servers[pos];
            e.date_last_accessed = e.date_last_accessed.max(s.date_last_accessed);
            let has_token = s.has_token();
            if s.user_link_type.is_some() {
                e.user_link_type = s.user_link_type;
            }
            if has_token {
                e.access_token = s.access_token;
                e.user_id = s.user_id;
            }
            macro_rules! copy_some {
                ($($f:ident),*) => { $( if s.$f.is_some() { e.$f = s.$f; } )* };
            }
            copy_some!(exchange_token, remote_address, manual_address, local_address, last_connection_mode, connect_server_id);
            if !s.name.is_empty() {
                e.name = s.name;
            }
            if s.manual_address_only {
                e.manual_address_only = true;
            }
            &self.servers[pos]
        } else {
            self.servers.push(s);
            self.servers.last().unwrap()
        }
    }

    /// Servers sorted by last access, most recent first (AUTH-032).
    pub fn sorted(&self) -> Vec<ServerInfo> {
        let mut v = self.servers.clone();
        v.sort_by_key(|s| std::cmp::Reverse(s.date_last_accessed));
        v
    }

    pub fn get(&self, id: &str) -> Option<&ServerInfo> {
        self.servers.iter().find(|s| s.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ServerInfo> {
        self.servers.iter_mut().find(|s| s.id == id)
    }

    /// AUTH-044: always deletes (the upstream ConnectServerId quirk is not replicated).
    pub fn remove(&mut self, id: &str) {
        self.servers.retain(|s| s.id != id);
    }

    pub fn clear(&mut self) {
        self.servers.clear();
    }

    /// `updateSavedServerId` bookkeeping (AUTH-043): the record of `old_id` takes `new_id` and
    /// loses its token and user, forcing a new sign-in. A stale record already holding `new_id`
    /// is replaced.
    pub fn replace_server_id(&mut self, old_id: &str, new_id: &str) {
        let Some(pos) = self.servers.iter().position(|s| s.id == old_id) else { return };
        let mut s = self.servers.remove(pos);
        self.servers.retain(|e| e.id != new_id);
        s.id = new_id.to_owned();
        s.access_token = None;
        s.user_id = None;
        self.servers.push(s);
    }
}

/// AUTH-041.
#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionState {
    SignedIn,
    ServerSignIn,
    ServerSelection,
    ServerUpdateNeeded,
    ServerMismatch,
    Unavailable,
}

/// Parse "10.10.7" / "12.4.0-beta" into a comparable triple.
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

pub fn version_supported(v: &str) -> bool {
    parse_version(v).is_some_and(|p| p >= MINIMUM_SERVER_VERSION)
}

/// AUTH-046: trim and lowercase a leading scheme.
pub fn normalize_address(addr: &str) -> String {
    let a = addr.trim();
    for (from, to) in [("Https:", "https:"), ("Http:", "http:"), ("HTTPS:", "https:"), ("HTTP:", "http:")] {
        if let Some(rest) = a.strip_prefix(from) {
            return format!("{to}{rest}");
        }
    }
    a.to_string()
}

/// AUTH-052: local address from a discovery reply.
pub fn discovered_local_address(address: &str, endpoint_address: Option<&str>) -> String {
    let from_endpoint = endpoint_address.and_then(|ep| {
        let host = ep.split(':').next().filter(|h| !h.is_empty())?;
        let port = url::Url::parse(address).ok()?.port_or_known_default()?;
        let scheme = url::Url::parse(address).ok()?.scheme().to_string();
        Some(format!("{scheme}://{host}:{port}"))
    });
    normalize_address(&from_endpoint.unwrap_or_else(|| address.to_string()))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Build a client for `address` (no token).
pub fn client_for(device: &DeviceInfo, address: &str) -> jellyfin_api::Result<Client> {
    let c = Client::new(device.clone())?;
    c.set_base_url(jellyfin_api::normalize_address(address)?);
    Ok(c)
}

/// Probe one address: `GET /System/Info/Public` (AUTH-035).
pub async fn probe(device: &DeviceInfo, address: &str) -> jellyfin_api::Result<(Client, PublicSystemInfo)> {
    let c = client_for(device, address)?;
    let info = tokio::time::timeout(CONNECT_TIMEOUT, c.get_public_system_info())
        .await
        .map_err(|_| jellyfin_api::Error::Other(format!("timed out connecting to {}", without_secrets(address))))??;
    Ok((c, info))
}

/// Candidate addresses with their mode and start delay (AUTH-035).
pub fn race_candidates(s: &ServerInfo) -> Vec<(String, ConnectionMode, Duration)> {
    let mut v: Vec<(String, ConnectionMode, Duration)> = Vec::new();
    let mut add = |a: &Option<String>, m, d| {
        if let Some(a) = a.as_deref().filter(|a| !a.is_empty()) {
            let a = normalize_address(a);
            if !v.iter().any(|(x, _, _)| x.eq_ignore_ascii_case(&a)) {
                let wait = if s.last_connection_mode == Some(m) { 0 } else { d };
                v.push((a, m, Duration::from_millis(wait)));
            }
        }
    };
    if !s.manual_address_only {
        add(&s.local_address, ConnectionMode::Local, 0);
    }
    add(&s.manual_address, ConnectionMode::Manual, 100);
    if !s.manual_address_only {
        add(&s.remote_address, ConnectionMode::Remote, 200);
    }
    v
}

/// Race all addresses of a saved server; first success wins (AUTH-035).
pub async fn try_reconnect(
    device: &DeviceInfo,
    s: &ServerInfo,
) -> Option<(Client, PublicSystemInfo, String, ConnectionMode)> {
    let candidates = race_candidates(s);
    if candidates.is_empty() {
        return None;
    }
    let mut set = tokio::task::JoinSet::new();
    for (addr, mode, delay) in candidates {
        let device = device.clone();
        set.spawn(async move {
            tokio::time::sleep(delay).await;
            probe(&device, &addr).await.map(|(c, i)| (c, i, addr, mode))
        });
    }
    while let Some(r) = set.join_next().await {
        match r {
            Ok(Ok(win)) => {
                set.abort_all();
                return Some(win);
            }
            Ok(Err(e)) => log::info!("connect attempt failed: {e}"),
            Err(e) => log::warn!("connect task: {e}"),
        }
    }
    None
}

/// The server knows the token no longer, or its user may not come in.
pub fn token_refused(e: &jellyfin_api::Error) -> bool {
    matches!(e.status().map(|s| s.as_u16()), Some(401 | 403))
}

/// Outcome of connecting to one server (AUTH-034…AUTH-040).
#[derive(Clone)]
pub struct ConnectResult {
    pub state: ConnectionState,
    /// Updated server record to persist.
    pub server: ServerInfo,
    pub client: Option<Client>,
    pub public_info: Option<PublicSystemInfo>,
    /// Who the saved token signed in.
    pub signed: Option<SignedIn>,
}

pub async fn connect_to_server(device: &DeviceInfo, saved: ServerInfo, auto_login: bool) -> ConnectResult {
    let mut server = saved.clone();
    let Some((client, info, _addr, mode)) = try_reconnect(device, &saved).await else {
        return ConnectResult { state: ConnectionState::Unavailable, server, client: None, public_info: None, signed: None };
    };
    let version = info.version.clone().unwrap_or_default();
    if !version_supported(&version) {
        return ConnectResult { state: ConnectionState::ServerUpdateNeeded, server, client: Some(client), public_info: Some(info), signed: None };
    }
    let responding_id = info.id.clone().unwrap_or_default();
    if !saved.id.is_empty() && !responding_id.is_empty() && saved.id != responding_id {
        return ConnectResult { state: ConnectionState::ServerMismatch, server, client: Some(client), public_info: Some(info), signed: None };
    }
    // Bookkeeping (AUTH-040).
    server.id = responding_id;
    if let Some(n) = info.server_name.clone() {
        server.name = n;
    }
    if let Some(l) = info.local_address.clone().filter(|l| !l.is_empty()) {
        server.local_address = Some(l);
    }
    server.last_connection_mode = Some(mode);
    server.date_last_accessed = now_ms();

    if !auto_login {
        // AUTH-039.
        server.access_token = None;
        server.user_id = None;
    }
    let mut signed = None;
    if server.has_token() {
        // AUTH-038: validate the token. (It mostly is good: whatever comes next is asked with it.)
        client.set_token(server.access_token.clone());
        client.set_user_id(server.user_id.clone());
        let (full, user) = tokio::join!(client.get_system_info(), complete_sign_in(&client));
        match full.and_then(|full| Ok((full, user?))) {
            Ok((full, user)) => {
                signed = Some(user);
                if let Some(n) = full.server_name {
                    server.name = n;
                }
                if let Some(l) = full.local_address.filter(|l| !l.is_empty()) {
                    server.local_address = Some(l);
                }
            }
            // The server is in trouble. The token may be good: nobody has to sign in again for that.
            Err(e) if !token_refused(&e) => {
                log::info!("the saved token could not be checked: {e}");
                return ConnectResult { state: ConnectionState::Unavailable, server: saved, client: None, public_info: Some(info), signed: None };
            }
            Err(e) => {
                log::info!("saved token rejected: {e}");
                server.access_token = None;
                server.user_id = None;
                client.set_token(None);
                client.set_user_id(None);
            }
        }
    }
    let state = if server.has_token() { ConnectionState::SignedIn } else { ConnectionState::ServerSignIn };
    ConnectResult { state, server, client: Some(client), public_info: Some(info), signed }
}

/// `updateSavedServerId` (Connect Anyway, AUTH-043): race the saved addresses again and return
/// the id of the server that answers now.
pub async fn update_saved_server_id(device: &DeviceInfo, s: &ServerInfo) -> Option<String> {
    let (_, info, _, _) = try_reconnect(device, s).await?;
    info.id.filter(|id| !id.is_empty())
}

/// Why no server was found at a typed address. The later says more than the earlier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AddError {
    NoAnswer,
    /// Something answers, but it is no Jellyfin server.
    NotAServer,
    TooOld,
}

/// The server at an address as somebody types it (AUTH-091). With no scheme both are asked at
/// once, and the answer over https counts first.
pub async fn add_server(device: &DeviceInfo, typed: &str) -> Result<ServerInfo, AddError> {
    let mut asked: FuturesOrdered<_> = address_candidates(typed).into_iter().map(|address| server_at(device, address)).collect();
    let mut why = AddError::NoAnswer;
    while let Some(answer) = asked.next().await {
        match answer {
            Ok(server) => return Ok(server),
            Err(e) => why = why.max(e),
        }
    }
    Err(why)
}

async fn server_at(device: &DeviceInfo, address: String) -> Result<ServerInfo, AddError> {
    use jellyfin_api::Error;
    let (_, info) = probe(device, &address).await.map_err(|e| {
        log::info!("{}: {e}", without_secrets(&address));
        match e {
            Error::Status { .. } | Error::Decode(_) => AddError::NotAServer,
            Error::Http(e) if e.is_decode() => AddError::NotAServer,
            _ => AddError::NoAnswer,
        }
    })?;
    let id = info.id.filter(|id| !id.is_empty()).ok_or(AddError::NotAServer)?;
    if !version_supported(info.version.as_deref().unwrap_or_default()) {
        return Err(AddError::TooOld);
    }
    Ok(ServerInfo {
        id,
        name: info.server_name.unwrap_or_default(),
        manual_address: Some(address),
        local_address: info.local_address.filter(|l| !l.is_empty()),
        last_connection_mode: Some(ConnectionMode::Manual),
        date_last_accessed: now_ms(),
        ..Default::default()
    })
}

/// Why sign-in failed (AUTH-111).
#[derive(Debug, Clone, PartialEq)]
pub enum SignInError {
    /// 401: `MessageInvalidUser`.
    InvalidUser,
    /// 403: `MessageUnauthorizedUser`.
    Unauthorized,
    /// Anything else: `HeaderConnectionFailure` / `MessageUnableToConnectToServer`.
    Connection(String),
}

impl SignInError {
    pub fn from_api(e: &jellyfin_api::Error) -> Self {
        match e.status().map(|s| s.as_u16()) {
            Some(401) => SignInError::InvalidUser,
            Some(403) => SignInError::Unauthorized,
            _ => SignInError::Connection(e.to_string()),
        }
    }
}

/// Apply a successful authentication to the record and client (AUTH-112).
pub fn apply_auth(server: &mut ServerInfo, client: &Client, auth: &AuthenticationResult) {
    let user_id = auth.user.as_ref().and_then(|u| u.id.clone());
    server.access_token = auth.access_token.clone();
    server.user_id = user_id.clone();
    if let Some(sid) = auth.server_id.clone().filter(|s| !s.is_empty()) {
        server.id = sid;
    }
    server.date_last_accessed = now_ms();
    client.set_token(auth.access_token.clone());
    client.set_user_id(user_id);
}

/// `POST /Users/AuthenticateByName` (AUTH-110).
pub async fn sign_in(client: &Client, username: &str, password: &str) -> Result<AuthenticationResult, SignInError> {
    let body = jellyfin_api::models::AuthenticateUserByName { username: Some(username.into()), pw: Some(password.into()) };
    client.authenticate_user_by_name(&body).await.map_err(|e| SignInError::from_api(&e))
}

/// The supported remote commands reported in capabilities (AUTH-162, PLAY-090).
pub fn supported_commands() -> Vec<GeneralCommandType> {
    use GeneralCommandType::*;
    vec![
        MoveUp, MoveDown, MoveLeft, MoveRight, PageUp, PageDown, PreviousLetter, NextLetter, ToggleOsd,
        ToggleContextMenu, Select, Back, SendKey, SendString, GoHome, GoToSettings, VolumeUp, VolumeDown, Mute,
        Unmute, ToggleMute, SetVolume, SetAudioStreamIndex, SetSubtitleStreamIndex, DisplayContent, GoToSearch,
        DisplayMessage, SetRepeatMode, SetShuffleQueue, ChannelUp, ChannelDown, PlayMediaSource, PlayTrailers,
    ]
}

/// `POST /Sessions/Capabilities/Full` (AUTH-162).
pub async fn report_capabilities(client: &Client) -> jellyfin_api::Result<()> {
    let caps = ClientCapabilitiesDto {
        playable_media_types: Some(vec![MediaType::Audio, MediaType::Video]),
        supported_commands: Some(supported_commands()),
        supports_persistent_identifier: Some(false),
        supports_media_control: Some(true),
        ..Default::default()
    };
    client.post_full_capabilities(&Default::default(), &caps).await
}

// ---------------------------------------------------------------- what to show next

/// Where a connection attempt started; decides how its result is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Start-up / reload (ConnectionRequired): error states show the connection error page.
    Startup,
    /// Select Server → Connect (AUTH-084).
    SelectServer,
    /// The web Add Server page (AUTH-092).
    AddServer,
}

/// The three states of the connection error page (AUTH-070…AUTH-072).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Mismatch,
    UpdateNeeded,
    Unavailable,
}

impl ErrorKind {
    pub fn id(self) -> &'static str {
        match self {
            ErrorKind::Mismatch => "mismatch",
            ErrorKind::UpdateNeeded => "update",
            ErrorKind::Unavailable => "unavailable",
        }
    }
    pub fn title_key(self) -> &'static str {
        match self {
            ErrorKind::Mismatch => "HeaderServerMismatch",
            ErrorKind::UpdateNeeded => "HeaderUpdateRequired",
            ErrorKind::Unavailable => "HeaderServerUnavailable",
        }
    }
}

/// What to do with a connection result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    SignedIn,
    Login,
    Wizard,
    SelectServer,
    ErrorPage(ErrorKind),
    /// `alert(text, title)`; `github` appends the server download link to `ServerUpdateNeeded`.
    Alert { text: &'static str, title: Option<&'static str>, github: bool },
}

/// Decision table of ConnectionRequired (AUTH-061…AUTH-063), Select Server (AUTH-084) and
/// Add Server (AUTH-092). `wizard_completed` is `StartupWizardCompleted` of the server.
pub fn decide(state: &ConnectionState, origin: Origin, wizard_completed: Option<bool>) -> Outcome {
    let wizard_done = wizard_completed.unwrap_or(true);
    match (state, origin) {
        (ConnectionState::SignedIn, _) => Outcome::SignedIn,
        (ConnectionState::ServerSignIn, Origin::SelectServer) => Outcome::Login,
        (ConnectionState::ServerSignIn, _) if !wizard_done => Outcome::Wizard,
        (ConnectionState::ServerSignIn, _) => Outcome::Login,
        (ConnectionState::ServerSelection, _) => Outcome::SelectServer,
        (ConnectionState::ServerUpdateNeeded, Origin::Startup) => Outcome::ErrorPage(ErrorKind::UpdateNeeded),
        (ConnectionState::ServerMismatch, Origin::Startup) => Outcome::ErrorPage(ErrorKind::Mismatch),
        (ConnectionState::Unavailable, Origin::Startup) => Outcome::ErrorPage(ErrorKind::Unavailable),
        (ConnectionState::ServerUpdateNeeded, _) => Outcome::Alert { text: "ServerUpdateNeeded", title: None, github: true },
        (_, Origin::AddServer) => Outcome::Alert { text: "MessageUnableToConnectToServer", title: Some("HeaderConnectionFailure"), github: false },
        (_, _) => Outcome::Alert { text: "MessageUnableToConnectToServer", title: None, github: false },
    }
}

/// Download link shown with `ServerUpdateNeeded` in alerts (AUTH-084, AUTH-092).
pub const SERVER_GITHUB_URL: &str = "https://github.com/jellyfin/jellyfin";

/// Candidate URLs of a typed address (AUTH-091): as given with a scheme, else https then http.
pub fn address_candidates(input: &str) -> Vec<String> {
    let input = normalize_address(input.trim().trim_end_matches('/'));
    if input.is_empty() {
        return Vec::new();
    }
    let lower = input.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        vec![input]
    } else {
        vec![format!("https://{input}"), format!("http://{input}")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_decisions() {
        use ConnectionState as S;
        assert_eq!(decide(&S::SignedIn, Origin::Startup, Some(true)), Outcome::SignedIn);
        assert_eq!(decide(&S::ServerSignIn, Origin::Startup, Some(true)), Outcome::Login);
        assert_eq!(decide(&S::ServerSignIn, Origin::Startup, Some(false)), Outcome::Wizard);
        assert_eq!(decide(&S::ServerSignIn, Origin::Startup, None), Outcome::Login);
        assert_eq!(decide(&S::ServerSelection, Origin::Startup, None), Outcome::SelectServer);
        assert_eq!(decide(&S::ServerMismatch, Origin::Startup, None), Outcome::ErrorPage(ErrorKind::Mismatch));
        assert_eq!(decide(&S::ServerUpdateNeeded, Origin::Startup, None), Outcome::ErrorPage(ErrorKind::UpdateNeeded));
        assert_eq!(decide(&S::Unavailable, Origin::Startup, None), Outcome::ErrorPage(ErrorKind::Unavailable));
    }

    #[test]
    fn select_and_add_server_decisions() {
        use ConnectionState as S;
        // AUTH-084: Select Server goes to login without the wizard check.
        assert_eq!(decide(&S::ServerSignIn, Origin::SelectServer, Some(false)), Outcome::Login);
        assert_eq!(decide(&S::Unavailable, Origin::SelectServer, None), Outcome::Alert { text: "MessageUnableToConnectToServer", title: None, github: false });
        assert_eq!(decide(&S::ServerMismatch, Origin::SelectServer, None), Outcome::Alert { text: "MessageUnableToConnectToServer", title: None, github: false });
        assert_eq!(decide(&S::ServerUpdateNeeded, Origin::SelectServer, None), Outcome::Alert { text: "ServerUpdateNeeded", title: None, github: true });
        // AUTH-092.
        assert_eq!(decide(&S::ServerSignIn, Origin::AddServer, Some(false)), Outcome::Wizard);
        assert_eq!(decide(&S::ServerSignIn, Origin::AddServer, Some(true)), Outcome::Login);
        assert_eq!(
            decide(&S::Unavailable, Origin::AddServer, None),
            Outcome::Alert { text: "MessageUnableToConnectToServer", title: Some("HeaderConnectionFailure"), github: false }
        );
        assert_eq!(decide(&S::ServerUpdateNeeded, Origin::AddServer, None), Outcome::Alert { text: "ServerUpdateNeeded", title: None, github: true });
    }

    #[test]
    fn add_server_candidates() {
        assert_eq!(address_candidates("jf.local:8096/"), vec!["https://jf.local:8096", "http://jf.local:8096"]);
        assert_eq!(address_candidates(" Http://jf.local// "), vec!["http://jf.local"]);
        assert_eq!(address_candidates("HTTPS://x"), vec!["https://x"]);
        assert!(address_candidates("  ").is_empty());
    }

    #[test]
    fn display_address_stays_put_when_discovery_switches_the_mode() {
        let mut creds = Credentials::default();
        creds.add_or_update(ServerInfo {
            id: "a".into(),
            manual_address: Some("http://127.0.0.1:8096".into()),
            last_connection_mode: Some(ConnectionMode::Manual),
            ..Default::default()
        });
        let before = creds.servers[0].display_address().map(str::to_owned);
        // LAN discovery merges the reported address and marks the server as local.
        creds.add_or_update(ServerInfo {
            id: "a".into(),
            local_address: Some("http://10.0.0.5:8096".into()),
            last_connection_mode: Some(ConnectionMode::Local),
            ..Default::default()
        });
        assert_eq!(creds.servers[0].address(), Some("http://10.0.0.5:8096"));
        assert_eq!(creds.servers[0].display_address().map(str::to_owned), before);
        let found = ServerInfo { local_address: Some("http://10.0.0.6:8096".into()), ..Default::default() };
        assert_eq!(found.display_address(), Some("http://10.0.0.6:8096"));
    }

    fn srv(id: &str, accessed: i64) -> ServerInfo {
        ServerInfo { id: id.into(), name: id.into(), date_last_accessed: accessed, ..Default::default() }
    }

    #[test]
    fn merge_keeps_token_unless_new_has_one() {
        let mut c = Credentials::default();
        let mut a = srv("a", 10);
        a.access_token = Some("tok".into());
        a.user_id = Some("u".into());
        c.add_or_update(a);
        let mut upd = srv("a", 5);
        upd.manual_address = Some("http://h:8096".into());
        c.add_or_update(upd);
        let s = c.get("a").unwrap();
        assert_eq!(s.access_token.as_deref(), Some("tok"));
        assert_eq!(s.date_last_accessed, 10);
        assert_eq!(s.manual_address.as_deref(), Some("http://h:8096"));
        c.add_or_update(srv("b", 20));
        assert_eq!(c.sorted().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["b", "a"]);
    }

    #[test]
    fn debug_shows_no_token() {
        let s = ServerInfo { access_token: Some("tok123".into()), exchange_token: Some("tok123".into()), ..srv("den", 1) };
        let all = format!("{s:?} {:?}", Credentials { servers: vec![s.clone()] });
        assert!(all.contains("den") && !all.contains("tok123"), "{all}");
    }

    #[test]
    fn serialises_like_web_credentials() {
        let mut c = Credentials::default();
        let mut s = srv("abc", 1);
        s.last_connection_mode = Some(ConnectionMode::Manual);
        s.manual_address_only = true;
        c.add_or_update(s);
        let json = serde_json::to_value(&c).unwrap();
        assert_eq!(json["Servers"][0]["Id"], "abc");
        assert_eq!(json["Servers"][0]["LastConnectionMode"], 2);
        assert_eq!(json["Servers"][0]["manualAddressOnly"], true);
        let back: Credentials = serde_json::from_value(json).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn address_selection_and_race_candidates() {
        let mut s = srv("a", 0);
        s.local_address = Some("http://192.168.1.2:8096".into());
        s.manual_address = Some("Https://jf.example.org".into());
        s.remote_address = Some("http://1.2.3.4:8096".into());
        assert_eq!(s.address(), Some("Https://jf.example.org"));
        s.last_connection_mode = Some(ConnectionMode::Remote);
        assert_eq!(s.address(), Some("http://1.2.3.4:8096"));
        let c = race_candidates(&s);
        assert_eq!(c.len(), 3);
        assert_eq!(c[1].0, "https://jf.example.org");
        // The address that was good the last time does not wait for the others.
        assert_eq!(c.iter().map(|c| c.2.as_millis()).collect::<Vec<_>>(), [0, 100, 0]);
        s.last_connection_mode = Some(ConnectionMode::Manual);
        assert_eq!(race_candidates(&s).iter().map(|c| c.2.as_millis()).collect::<Vec<_>>(), [0, 0, 200]);
        s.manual_address_only = true;
        assert_eq!(race_candidates(&s).len(), 1);
    }

    #[test]
    fn replace_server_id_forces_sign_in() {
        let mut c = Credentials::default();
        let mut a = srv("old", 10);
        a.access_token = Some("tok".into());
        a.user_id = Some("u".into());
        a.manual_address = Some("http://h".into());
        c.add_or_update(a);
        c.add_or_update(srv("new", 1));
        c.add_or_update(srv("other", 2));
        c.replace_server_id("old", "new");
        assert_eq!(c.servers.len(), 2);
        let s = c.get("new").unwrap();
        assert_eq!(s.manual_address.as_deref(), Some("http://h"));
        assert!(!s.has_token());
        assert!(s.user_id.is_none());
        assert!(c.get("old").is_none());
        c.replace_server_id("missing", "x");
        assert_eq!(c.servers.len(), 2);
    }

    #[test]
    fn capabilities_list_matches_web_dashboard() {
        // X-176: exactly `Dashboard.capabilities().SupportedCommands`, in order.
        let names: Vec<String> = supported_commands().iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(names.len(), 33);
        assert_eq!(names.first().map(String::as_str), Some("MoveUp"));
        assert_eq!(names.last().map(String::as_str), Some("PlayTrailers"));
        assert!(!names.iter().any(|n| n == "ToggleFullscreen" || n == "SetMaxStreamingBitrate"));
    }

    #[test]
    fn versions() {
        assert!(version_supported("10.10.0"));
        assert!(version_supported("12.4.0"));
        assert!(!version_supported("10.9.11"));
        assert!(version_supported("10.11.0-rc1"));
        assert!(!version_supported("garbage"));
    }

    #[test]
    fn discovery_address_mapping() {
        assert_eq!(
            discovered_local_address("http://172.17.0.2:8096", Some("192.168.1.5:0")),
            "http://192.168.1.5:8096"
        );
        assert_eq!(discovered_local_address("http://h:8096", None), "http://h:8096");
    }

    #[test]
    fn sign_in_error_mapping() {
        let e = jellyfin_api::Error::Status { status: reqwest_status(401), body: String::new() };
        assert_eq!(SignInError::from_api(&e), SignInError::InvalidUser);
        let e = jellyfin_api::Error::Status { status: reqwest_status(403), body: String::new() };
        assert_eq!(SignInError::from_api(&e), SignInError::Unauthorized);
    }

    fn reqwest_status(code: u16) -> jellyfin_api::StatusCode {
        jellyfin_api::StatusCode::from_u16(code).unwrap()
    }
}

/// End-to-end tests against the in-process fake server (crates/fake-server).
#[cfg(test)]
mod live_tests {
    use super::*;

    fn device() -> DeviceInfo {
        DeviceInfo { client: "Kurara".into(), device: "test".into(), device_id: "dev-test".into(), version: "2.1.0".into() }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap()
    }

    #[test]
    fn add_server_probes_and_builds_record() {
        rt().block_on(async {
            let addr = fake_server::spawn(0).await;
            let server = add_server(&device(), &format!("{addr}")).await.unwrap();
            assert_eq!(server.id, fake_server::SERVER_ID);
            assert_eq!(server.name, "Fake Jellyfin");
            assert_eq!(server.manual_address.as_deref(), Some(format!("http://{addr}").as_str()));
            assert_eq!(server.last_connection_mode, Some(ConnectionMode::Manual));
        });
    }

    #[test]
    fn saved_token_signs_in_and_revoked_token_goes_to_login() {
        rt().block_on(async {
            let addr = fake_server::spawn(0).await;
            let base = ServerInfo {
                id: fake_server::SERVER_ID.into(),
                manual_address: Some(format!("http://{addr}")),
                last_connection_mode: Some(ConnectionMode::Manual),
                user_id: Some(fake_server::USER_ID.into()),
                access_token: Some(fake_server::TOKEN.into()),
                ..Default::default()
            };
            let ok = connect_to_server(&device(), base.clone(), true).await;
            assert_eq!(ok.state, ConnectionState::SignedIn);
            assert!(ok.server.has_token());

            // AUTH-038: a rejected token is cleared silently and the user must sign in again.
            let revoked = ServerInfo { access_token: Some("revoked".into()), ..base.clone() };
            let r = connect_to_server(&device(), revoked, true).await;
            assert_eq!(r.state, ConnectionState::ServerSignIn);
            assert!(!r.server.has_token());

            // AUTH-039: Remember Me off forgets the token at connect.
            let r = connect_to_server(&device(), base.clone(), false).await;
            assert_eq!(r.state, ConnectionState::ServerSignIn);

            // AUTH-037: a different server answering at the address is a mismatch.
            let other = ServerInfo { id: "someoneelse".into(), ..base };
            assert_eq!(connect_to_server(&device(), other.clone(), true).await.state, ConnectionState::ServerMismatch);
            // AUTH-043: Connect Anyway adopts the id of the server that answers.
            assert_eq!(update_saved_server_id(&device(), &other).await.as_deref(), Some(fake_server::SERVER_ID));
        });
    }

    #[test]
    fn unreachable_server_is_unavailable_and_sign_in_works() {
        rt().block_on(async {
            let dead = ServerInfo { id: "x".into(), manual_address: Some("http://127.0.0.1:9".into()), ..Default::default() };
            assert_eq!(connect_to_server(&device(), dead, true).await.state, ConnectionState::Unavailable);

            let addr = fake_server::spawn(0).await;
            let client = client_for(&device(), &format!("http://{addr}")).unwrap();
            let auth = sign_in(&client, "demo", "").await.unwrap();
            assert_eq!(auth.access_token.as_deref(), Some(fake_server::TOKEN));
            assert_eq!(auth.server_id.as_deref(), Some(fake_server::SERVER_ID));
        });
    }
}
