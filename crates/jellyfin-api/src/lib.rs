//! Jellyfin server API client.
//!
//! * [`Client`] carries the server address, device identity and access token, and exposes one
//!   async method per server endpoint (generated, see [`generated::api`]) plus `*_url` builders
//!   for GET endpoints (images, streams, downloads).
//! * [`models`] holds every DTO / enum of the server API.
//! * [`ws`] is the `/socket` websocket client, [`discovery`] finds servers on the LAN.

#[doc(hidden)]
pub mod de;
pub mod discovery;
pub mod download;
pub mod generated;
mod secrets;
pub mod ws;

pub use generated::models;
pub use secrets::without_secrets;

use std::sync::{Arc, RwLock};
use std::time::Duration;

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
pub use reqwest::StatusCode;
use reqwest::header::HeaderValue;
use reqwest::{Method, RequestBuilder};
use serde::de::DeserializeOwned;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[source] reqwest::Error),
    #[error("no answer from the server in time")]
    NoAnswer,
    #[error("server returned {status}: {body}")]
    Status { status: StatusCode, body: String },
    #[error("invalid response: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("invalid server address: {0}")]
    Url(#[from] url::ParseError),
    #[error("websocket: {0}")]
    WebSocket(String),
    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn status(&self) -> Option<StatusCode> {
        match self {
            Error::Status { status, .. } => Some(*status),
            Error::Http(e) => e.status(),
            _ => None,
        }
    }
    pub fn is_unauthorized(&self) -> bool {
        self.status() == Some(StatusCode::UNAUTHORIZED)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Identity this client reports to the server (shown in the dashboard's device list).
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    pub client: String,
    pub device: String,
    pub device_id: String,
    pub version: String,
}

#[derive(Clone, Default)]
struct State {
    base: Option<url::Url>,
    token: Option<String>,
    user_id: Option<String>,
}

/// A connection to one Jellyfin server. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    device: Arc<RwLock<DeviceInfo>>,
    state: Arc<RwLock<State>>,
    unauthorized: Arc<RwLock<Option<Unauthorized>>>,
}

type Unauthorized = Arc<dyn Fn() + Send + Sync>;

const HEADER_VALUE: &AsciiSet = &CONTROLS.add(b'"').add(b',').add(b'=');
const PATH_SEGMENT: &AsciiSet =
    &CONTROLS.add(b' ').add(b'"').add(b'#').add(b'<').add(b'>').add(b'?').add(b'`').add(b'{').add(b'}').add(b'/').add(b'%');
const QUERY: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'<')
    .add(b'>')
    .add(b'&')
    .add(b'+')
    .add(b'=')
    .add(b'%')
    .add(b'?');

/// Intern a dynamic query key (only used for rare dictionary parameters; bounded by distinct keys).
#[doc(hidden)]
pub fn leak_key(k: String) -> &'static str {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static KEYS: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = KEYS.lock().unwrap();
    let set = g.get_or_insert_with(HashSet::new);
    if let Some(existing) = set.get(k.as_str()) {
        return existing;
    }
    let leaked: &'static str = Box::leak(k.into_boxed_str());
    set.insert(leaked);
    leaked
}

#[doc(hidden)]
pub fn encode_path(s: &str) -> String {
    utf8_percent_encode(s, PATH_SEGMENT).to_string()
}

fn encode_query(s: &str) -> String {
    utf8_percent_encode(s, QUERY).to_string()
}

/// Normalise a user-entered server address: add scheme, strip trailing slashes and a `/web` suffix.
pub fn normalize_address(input: &str) -> Result<url::Url> {
    let mut s = input.trim().to_string();
    if !s.contains("://") {
        s = format!("http://{s}");
    }
    let mut u = url::Url::parse(&s)?;
    let mut path = u.path().trim_end_matches('/').to_string();
    for suffix in ["/web/index.html", "/web"] {
        if path.to_ascii_lowercase().ends_with(suffix) {
            path.truncate(path.len() - suffix.len());
        }
    }
    u.set_path(&path);
    u.set_query(None);
    u.set_fragment(None);
    Ok(u)
}

type FailureHandler = Box<dyn Fn(StatusCode, Option<String>) + Send + Sync>;
static FAILURE_HANDLER: std::sync::OnceLock<FailureHandler> = std::sync::OnceLock::new();

/// Register a process-wide handler for failed API responses: `(status, X-Application-Error-Code)`
/// (the web client's `onRequestFail`, X-101). Only the first registration takes effect.
pub fn set_request_failure_handler(f: impl Fn(StatusCode, Option<String>) + Send + Sync + 'static) {
    let _ = FAILURE_HANDLER.set(Box::new(f));
}

static ACCEPT_INVALID_CERTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Accept invalid TLS certificates for all clients created afterwards (`main.ignoreSSLErrors`,
/// `--ignore-certificate-errors`, AUTH-023).
pub fn set_accept_invalid_certs(on: bool) {
    ACCEPT_INVALID_CERTS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether invalid TLS certificates are accepted (see [`set_accept_invalid_certs`]).
pub fn accept_invalid_certs() -> bool {
    ACCEPT_INVALID_CERTS.load(std::sync::atomic::Ordering::Relaxed)
}

static USER_AGENT: RwLock<Option<String>> = RwLock::new(None);
static ACCEPT_LANGUAGE: RwLock<String> = RwLock::new(String::new());
static CA_BUNDLE: RwLock<Option<std::path::PathBuf>> = RwLock::new(None);

/// The app-wide User-Agent for every client created afterwards (AUTH-161, DESK-219). Default
/// `<Client without spaces>/<Version>`. Empty resets to the default.
pub fn set_user_agent(ua: impl Into<String>) {
    *USER_AGENT.write().unwrap_or_else(|e| e.into_inner()) = Some(ua.into()).filter(|s| !s.is_empty());
}

/// The configured app-wide User-Agent, if any.
pub fn user_agent() -> Option<String> {
    USER_AGENT.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Use only the CA certificates of this PEM bundle for TLS (system bundle on Linux,
/// `main.autodetectCertBundle`, DESK-064). `None` = the platform's default roots.
pub fn set_ca_bundle(path: Option<std::path::PathBuf>) {
    *CA_BUNDLE.write().unwrap_or_else(|e| e.into_inner()) = path;
}

/// The bundle of [`set_ca_bundle`].
pub fn ca_bundle() -> Option<std::path::PathBuf> {
    CA_BUNDLE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// A `reqwest` client builder with the app's TLS policy (invalid-certificate acceptance and the
/// CA bundle) and User-Agent applied (DESK-006, DESK-064, DESK-219). `fallback_ua` is used when
/// no app-wide User-Agent was set.
pub fn http_builder(fallback_ua: &str) -> reqwest::ClientBuilder {
    let ua = user_agent().unwrap_or_else(|| fallback_ua.to_string());
    let mut b = reqwest::Client::builder().user_agent(ua).tls_danger_accept_invalid_certs(accept_invalid_certs());
    if let Some(path) = ca_bundle() {
        match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|pem| reqwest::Certificate::from_pem_bundle(&pem).map_err(|e| e.to_string())) {
            Ok(certs) if !certs.is_empty() => b = b.tls_certs_only(certs),
            Ok(_) => log::warn!("CA bundle {} has no certificates", path.display()),
            Err(e) => log::warn!("CA bundle {}: {e}", path.display()),
        }
    }
    b
}

/// `Accept-Language` sent with every API request (the SDK's `deviceInfo.languages`, AUTH-161,
/// AUTH-181), e.g. `pt-br, pt`. Empty sends none.
pub fn set_accept_language(value: &str) {
    *ACCEPT_LANGUAGE.write().unwrap_or_else(|e| e.into_inner()) = value.to_owned();
}

fn accept_language() -> String {
    ACCEPT_LANGUAGE.read().map(|s| s.clone()).unwrap_or_default()
}

/// Add the `Accept-Language` header when one is configured.
fn with_language(rb: RequestBuilder) -> RequestBuilder {
    let lang = accept_language();
    if lang.is_empty() { rb } else { rb.header("Accept-Language", lang) }
}

tokio::task_local! {
    static PATIENCE: Duration;
}

/// The requests of `work` may take this long until their answer starts: more than usual, for what the
/// server does to many items.
pub async fn with_patience<T>(limit: Duration, work: impl Future<Output = T>) -> T {
    PATIENCE.scope(limit, work).await
}

/// How long the server has until its answer to a request starts.
fn patience(method: &Method, path: &str) -> Duration {
    let part = |p: &str| path.contains(p);
    if part("/UserFavoriteItems/") || part("/UserPlayedItems/") {
        // (The next click on the same button waits for this one.)
        Duration::from_secs(20)
    } else if part("/Backup/") {
        // (Written whole before the answer.)
        Duration::from_secs(3600)
    } else if *method == Method::GET && !part("/Remote") && !part("/Packages") && !part("/Tuners/Discover") {
        Duration::from_secs(60)
    } else {
        // What the server may really work on: other services, playback, deleting files.
        Duration::from_secs(300)
    }
}

/// The start of the answer. Without a limit a server that accepts the request and says nothing keeps
/// whatever waits for it waiting forever. (Streams and downloads go through `http` and have none.)
async fn answer(rb: RequestBuilder, limit: Option<Duration>) -> Result<reqwest::Response> {
    let (http, request) = rb.build_split();
    let request = request?;
    let limit = limit.or_else(|| PATIENCE.try_with(|p| *p).ok()).unwrap_or_else(|| patience(request.method(), request.url().path()));
    Ok(tokio::time::timeout(limit, http.execute(request)).await.map_err(|_| Error::NoAnswer)??)
}

/// Bytes from an address of somebody else: so long until the answer starts, and so long for all of it.
async fn picture(rb: RequestBuilder, start: Duration, body: Duration) -> Result<bytes::Bytes> {
    let resp = answer(rb, Some(start)).await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(Error::Status { status, body: String::new() });
    }
    Ok(tokio::time::timeout(body, resp.bytes()).await.map_err(|_| Error::NoAnswer)??)
}

impl Client {
    pub fn new(device: DeviceInfo) -> Result<Self> {
        let http = http_builder(&format!("{}/{}", device.client.replace(' ', ""), device.version))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()?;
        Ok(Client { http, device: Arc::new(RwLock::new(device)), state: Arc::default(), unauthorized: Arc::default() })
    }

    /// Calls `f` each time the server answers a request of this client or of a clone with 401: it
    /// does not take the token any more. Only the last `f` that was set is called. An answer that
    /// came from elsewhere does not count, nor does the web socket, nor what goes through
    /// [`Client::http`]. (`f` must not hold the client: neither would ever be freed.)
    pub fn on_unauthorized(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.unauthorized.write().unwrap() = Some(Arc::new(f));
    }

    /// Looks at an answer that is no success.
    pub(crate) fn refused(&self, resp: &reqwest::Response) {
        // (Asked for by its address, for one that sent us on to somebody else.)
        if resp.status() == StatusCode::UNAUTHORIZED && self.is_own(resp.url().as_str()) {
            let f = self.unauthorized.read().unwrap().clone();
            f.into_iter().for_each(|f| f());
        }
    }

    /// The underlying HTTP client (for downloads that need streaming).
    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn set_base_url(&self, url: url::Url) {
        self.state.write().unwrap().base = Some(url);
    }
    pub fn base_url(&self) -> Option<url::Url> {
        self.state.read().unwrap().base.clone()
    }
    pub fn set_token(&self, token: Option<String>) {
        self.state.write().unwrap().token = token;
    }
    pub fn token(&self) -> Option<String> {
        self.state.read().unwrap().token.clone()
    }
    pub fn set_user_id(&self, id: Option<String>) {
        self.state.write().unwrap().user_id = id;
    }
    pub fn user_id(&self) -> Option<String> {
        self.state.read().unwrap().user_id.clone()
    }
    pub fn device(&self) -> DeviceInfo {
        self.device.read().unwrap().clone()
    }
    pub fn set_device_name(&self, name: &str) {
        self.device.write().unwrap().device = name.to_string();
    }

    /// The `Authorization` header value (`MediaBrowser Client=…, Device=…, DeviceId=…, Version=…, Token=…`).
    pub fn auth_header(&self) -> String {
        let d = self.device.read().unwrap();
        let mut s = format!(
            "MediaBrowser Client=\"{}\", Device=\"{}\", DeviceId=\"{}\", Version=\"{}\"",
            utf8_percent_encode(&d.client, HEADER_VALUE),
            utf8_percent_encode(&d.device, HEADER_VALUE),
            utf8_percent_encode(&d.device_id, HEADER_VALUE),
            utf8_percent_encode(&d.version, HEADER_VALUE),
        );
        if let Some(t) = &self.state.read().unwrap().token {
            s.push_str(&format!(", Token=\"{t}\""));
        }
        s
    }

    /// [`Client::auth_header`], marked so that no `Debug` of a request shows it.
    pub(crate) fn authorization(&self) -> Result<HeaderValue, reqwest::header::InvalidHeaderValue> {
        let mut value = HeaderValue::try_from(self.auth_header())?;
        value.set_sensitive(true);
        Ok(value)
    }

    /// Tells the server who asks.
    pub(crate) fn signed(&self, rb: RequestBuilder) -> RequestBuilder {
        match self.authorization() {
            Ok(value) => rb.header("Authorization", value),
            // (What fits in no header fails when it is sent.)
            Err(_) => rb.header("Authorization", self.auth_header()),
        }
    }

    fn base_str(&self) -> String {
        self.state
            .read()
            .unwrap()
            .base
            .as_ref()
            .map(|u| u.as_str().trim_end_matches('/').to_string())
            .unwrap_or_default()
    }

    /// Build an absolute URL for `path` with the given query (no token).
    pub fn url(&self, path: &str, query: &[(&str, String)]) -> String {
        let mut s = format!("{}{}", self.base_str(), path);
        for (i, (k, v)) in query.iter().enumerate() {
            s.push(if i == 0 { '?' } else { '&' });
            s.push_str(k);
            s.push('=');
            s.push_str(&encode_query(v));
        }
        s
    }

    /// Like [`Client::url`] but appends `ApiKey=<token>` so the URL works without headers
    /// (mpv streams, image loading, downloads).
    pub fn url_with_token(&self, path: &str, query: &[(&str, String)]) -> String {
        let mut q: Vec<(&str, String)> = query.to_vec();
        if let Some(t) = self.token()
            && !q.iter().any(|(k, _)| k.eq_ignore_ascii_case("api_key") || k.eq_ignore_ascii_case("ApiKey")) {
                q.push(("ApiKey", t));
            }
        self.url(path, &q)
    }

    #[doc(hidden)]
    pub fn request(&self, method: Method, path: &str, query: &[(&'static str, String)]) -> RequestBuilder {
        let rb = self.signed(self.http.request(method, self.url(path, query)));
        with_language(rb.header("Accept", "application/json; profile=\"PascalCase\""))
    }

    async fn check(&self, rb: RequestBuilder) -> Result<reqwest::Response> {
        let resp = answer(rb, None).await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        self.refused(&resp);
        let code = resp.headers().get("X-Application-Error-Code").and_then(|v| v.to_str().ok()).map(str::to_owned);
        if let Some(h) = FAILURE_HANDLER.get() {
            h(status, code);
        }
        let body = resp.text().await.unwrap_or_default();
        Err(Error::Status { status, body: self.start_of(&body, 500) })
    }

    #[doc(hidden)]
    pub async fn send_json<T: DeserializeOwned>(&self, rb: RequestBuilder) -> Result<T> {
        let resp = self.check(rb).await?;
        let bytes = resp.bytes().await?;
        if bytes.is_empty() {
            // Some endpoints return 204 for "no data"; let `Option`-like types decode null.
            return Ok(serde_json::from_slice(b"null")?);
        }
        serde_json::from_slice(&bytes).map_err(|e| {
            log::warn!("decode failure: {e}; body starts {:?}", self.start_of(&String::from_utf8_lossy(&bytes[..bytes.len().min(4000)]), 300));
            Error::Decode(e)
        })
    }

    #[doc(hidden)]
    pub async fn send_empty(&self, rb: RequestBuilder) -> Result<()> {
        self.check(rb).await?;
        Ok(())
    }

    #[doc(hidden)]
    pub async fn send_bytes(&self, rb: RequestBuilder) -> Result<bytes::Bytes> {
        Ok(self.check(rb).await?.bytes().await?)
    }

    /// Does this address belong to the server this client talks to?
    fn is_own(&self, url: &str) -> bool {
        url::Url::parse(url).is_ok_and(|u| u.has_host() && self.base_url().is_some_and(|b| b.origin() == u.origin()))
    }

    fn get_request(&self, url: &str) -> RequestBuilder {
        let rb = with_language(self.http.get(url));
        if self.is_own(url) { self.signed(rb) } else { rb }
    }

    /// Fetch an address, usually a picture. Only the server itself is told who asks: the pictures
    /// of an image search are on the pages of others, and the sign-in is none of their business.
    pub async fn get_bytes(&self, url: &str) -> Result<bytes::Bytes> {
        let rb = self.get_request(url);
        if self.is_own(url) {
            return Ok(self.check(rb).await?.bytes().await?);
        }
        // (A "401" from elsewhere says nothing about our sign-in: not for `FAILURE_HANDLER`.)
        // (Pictures. Who waits for one joins the request that is under way: it has to end.)
        picture(rb, Duration::from_secs(30), Duration::from_secs(120)).await
    }

    /// Generic JSON call for endpoints not in the spec (plugins expose their own).
    pub async fn call_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&'static str, String)],
        body: Option<&serde_json::Value>,
    ) -> Result<T> {
        let mut rb = self.request(method, path, query);
        if let Some(b) = body {
            rb = rb.json(b);
        }
        self.send_json(rb).await
    }
}

/// Serialisation of query/path parameter values.
pub trait QueryValue {
    fn to_query(&self) -> String;
}

impl QueryValue for String {
    fn to_query(&self) -> String {
        self.clone()
    }
}
impl QueryValue for str {
    fn to_query(&self) -> String {
        self.to_string()
    }
}
impl<T: QueryValue + ?Sized> QueryValue for &T {
    fn to_query(&self) -> String {
        (**self).to_query()
    }
}
impl QueryValue for bool {
    fn to_query(&self) -> String {
        if *self { "true".into() } else { "false".into() }
    }
}
macro_rules! qv_num {
    ($($t:ty),*) => { $( impl QueryValue for $t { fn to_query(&self) -> String { self.to_string() } } )* };
}
qv_num!(i32, i64, u32, u64, f32, f64);
impl<T: QueryValue> QueryValue for Vec<T> {
    fn to_query(&self) -> String {
        self.iter().map(|v| v.to_query()).collect::<Vec<_>>().join(",")
    }
}
impl<T: QueryValue> QueryValue for [T] {
    fn to_query(&self) -> String {
        self.iter().map(|v| v.to_query()).collect::<Vec<_>>().join(",")
    }
}

#[cfg(test)]
mod testing {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A server that answers every request with this. A header ends its line itself.
    pub async fn server(status: &str, header: &str, body: &str) -> url::Url {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", l.local_addr().unwrap());
        let answer = format!("HTTP/1.1 {status}\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s.read(&mut [0; 4096]).await;
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        address.parse().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> Client {
        let c = Client::new(DeviceInfo {
            client: "Kurara".into(),
            device: "My PC, \"den\"".into(),
            device_id: "abc".into(),
            version: "2.1.0".into(),
        })
        .unwrap();
        c.set_base_url(normalize_address("demo.example.org:8096/web/").unwrap());
        c
    }

    #[test]
    fn normalizes_addresses() {
        assert_eq!(normalize_address("host").unwrap().as_str(), "http://host/");
        assert_eq!(normalize_address("https://h/jf/web/index.html").unwrap().as_str(), "https://h/jf");
        assert_eq!(normalize_address(" http://h:8096/ ").unwrap().as_str(), "http://h:8096/");
    }

    #[test]
    fn auth_header_escapes_and_adds_token() {
        let c = client();
        assert_eq!(
            c.auth_header(),
            "MediaBrowser Client=\"Kurara\", Device=\"My PC%2C %22den%22\", DeviceId=\"abc\", Version=\"2.1.0\""
        );
        c.set_token(Some("tok".into()));
        assert!(c.auth_header().ends_with(", Token=\"tok\""));
    }

    /// One that sends us on to somebody else has not refused anything itself.
    #[tokio::test]
    async fn only_the_server_itself_can_refuse_the_sign_in() {
        let refuses = testing::server("401 Unauthorized", "", "").await;
        let sends_on = testing::server("302 Found", &format!("Location: {refuses}\r\n"), "").await;
        let c = client();
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        c.on_unauthorized(move || tell.send(()).unwrap());
        c.set_base_url(sends_on);
        assert!(c.clone().get_current_user().await.unwrap_err().is_unauthorized());
        assert!(told.try_recv().is_err());
        c.set_base_url(refuses);
        assert!(c.clone().get_current_user().await.unwrap_err().is_unauthorized());
        assert!(told.try_recv().is_ok() && told.try_recv().is_err());
    }

    #[test]
    fn every_request_has_a_limit() {
        let s = |m, p| patience(&m, p).as_secs();
        assert_eq!(s(Method::POST, "/UserFavoriteItems/1"), 20);
        assert_eq!(s(Method::DELETE, "/jf/UserPlayedItems/1"), 20);
        assert_eq!(s(Method::GET, "/Items"), 60);
        assert_eq!(s(Method::GET, "/Items/1/RemoteImages"), 300);
        assert_eq!(s(Method::POST, "/Items/1/PlaybackInfo"), 300);
        assert_eq!(s(Method::POST, "/Backup/Create"), 3600);
    }

    /// A server that takes the request and says nothing.
    #[tokio::test]
    async fn a_silent_server_is_given_up() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let c = client();
        c.set_base_url(normalize_address(&l.local_addr().unwrap().to_string()).unwrap());
        let r = answer(c.request(Method::POST, "/UserFavoriteItems/1", &[]), Some(Duration::from_millis(200))).await;
        assert!(matches!(r, Err(Error::NoAnswer)), "{r:?}");
        let t = std::time::Instant::now();
        let r = with_patience(Duration::from_millis(200), c.call_json::<()>(Method::POST, "/UserPlayedItems/1", &[], None)).await;
        assert!(matches!(r, Err(Error::NoAnswer)) && t.elapsed() < Duration::from_secs(5), "{r:?}");
    }

    /// An address of somebody else that says nothing: the picture is given up, too.
    #[tokio::test]
    async fn a_silent_picture_host_is_given_up() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/a.jpg", l.local_addr().unwrap());
        let (short, c) = (Duration::from_millis(200), client());
        let r = picture(c.get_request(&url), short, short).await;
        assert!(matches!(r, Err(Error::NoAnswer)), "{r:?}");
        // One that stops halfway.
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s.read(&mut [0; 1024]).await;
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nabc").await;
                held.push(s);
            }
        });
        let r = picture(c.get_request(&url), Duration::from_secs(10), short).await;
        assert!(matches!(r, Err(Error::NoAnswer)), "{r:?}");
    }

    #[test]
    fn only_the_server_itself_gets_the_sign_in() {
        let c = client();
        c.set_token(Some("tok".into()));
        let auth = |url: &str| c.get_request(url).build().unwrap().headers().values().any(|v| v.to_str().is_ok_and(|v| v.contains("tok")));
        assert!(auth("http://demo.example.org:8096/Items/1/Images/Primary?tag=a"));
        for other in [
            "https://image.tmdb.org/t/p/original/a.jpg",
            "https://demo.example.org:8096/Items/1/Images/Primary",
            "http://demo.example.org/Items/1/Images/Primary",
            "http://demo.example.org:8096@evil.example/a.jpg",
            "http://demo.example.org.evil.example:8096/a.jpg",
        ] {
            assert!(!auth(other), "{other}");
        }
        c.set_base_url(normalize_address("https://h/jf").unwrap());
        assert!(auth("https://H:443/jf/Items/1/Images/Primary"));
    }

    #[test]
    fn sends_accept_language() {
        let c = client();
        set_accept_language("pt-br, pt");
        let r = c.request(Method::GET, "/System/Info", &[]).build().unwrap();
        assert_eq!(r.headers().get("Accept-Language").unwrap(), "pt-br, pt");
        set_accept_language("");
        let r = c.request(Method::GET, "/System/Info", &[]).build().unwrap();
        assert!(r.headers().get("Accept-Language").is_none());
    }

    #[test]
    fn builds_urls() {
        let c = client();
        c.set_token(Some("tok".into()));
        let u = c.url_with_token("/Items/1/Images/Primary", &[("fillWidth", "300".into()), ("tag", "a b&c".into())]);
        assert_eq!(u, "http://demo.example.org:8096/Items/1/Images/Primary?fillWidth=300&tag=a%20b%26c&ApiKey=tok");
        assert_eq!(vec![1, 2, 3].to_query(), "1,2,3");
        assert_eq!(models::ImageType::Primary.to_query(), "Primary");
    }

    #[test]
    fn decodes_websocket_messages() {
        let m: models::OutboundWebSocketMessage =
            serde_json::from_str(r#"{"MessageType":"ForceKeepAlive","Data":30,"MessageId":"x"}"#).unwrap();
        assert!(matches!(m, models::OutboundWebSocketMessage::ForceKeepAlive(_)));
        let m: models::OutboundWebSocketMessage =
            serde_json::from_str(r#"{"MessageType":"SomethingNew","Data":1}"#).unwrap();
        assert!(matches!(m, models::OutboundWebSocketMessage::Unknown));
    }

    #[test]
    fn decodes_items_with_unknown_enum_values() {
        let v = r#"{"Items":[{"Name":"X","Id":"1","Type":"FutureKind","ImageTags":{"Primary":"t"},"UserData":{"Played":true}}],"TotalRecordCount":1}"#;
        let r: models::BaseItemDtoQueryResult = serde_json::from_str(v).unwrap();
        let it = &r.items.as_ref().unwrap()[0];
        assert_eq!(it.r#type, Some(models::BaseItemKind::Unknown));
        assert_eq!(it.user_data.as_ref().unwrap().played, Some(true));
    }
}

#[cfg(test)]
mod lenient_tests {
    #[test]
    fn display_preferences_with_null_custom_prefs() {
        let v = r#"{"Id":"x","CustomPrefs":{"tvhome":null,"skipBackLength":"10000"},"Client":"emby"}"#;
        let d: crate::models::DisplayPreferencesDto = serde_json::from_str(v).unwrap();
        let p = d.custom_prefs.unwrap();
        assert_eq!(p.get("skipBackLength").map(String::as_str), Some("10000"));
        assert!(!p.contains_key("tvhome"));
    }
}
