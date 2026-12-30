//! What gives access to a server stays out of the log, of error texts and of every `Debug`.

use std::fmt;

use crate::{Client, Error, models};

/// `text` with "…" in place of what follows the name of a token, of a password or of the secret of
/// a Quick Connect request: in an address, in a header or in JSON.
pub fn without_secrets(text: &str) -> String {
    const NAMES: [&str; 6] = ["apikey", "api_key", "token", "secret", "password", "\"pw"];
    let lower = text.to_ascii_lowercase();
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    while let Some(name) = NAMES.iter().filter_map(|n| lower[at..].find(n).map(|i| at + i + n.len())).min() {
        let until = |from: usize, end: fn(char) -> bool| lower[from..].find(end).map_or(text.len(), |i| from + i);
        let value = until(name, |c| !matches!(c, '"' | '\\' | ' ' | ':' | '='));
        out += &text[at..value];
        at = value;
        // (Only the word itself, in a sentence.)
        if lower[name..value].contains([':', '=']) {
            at = until(value, |c| matches!(c, '"' | '\\' | ' ' | '&' | '#' | ',' | '}' | '<' | '\n'));
            out += if at > value { "…" } else { "" };
        }
    }
    out + &text[at..]
}

impl From<reqwest::Error> for Error {
    /// Of the address host and path stay: there may be a token in the rest.
    fn from(mut e: reqwest::Error) -> Self {
        if let Some(address) = e.url_mut() {
            address.set_query(None);
            address.set_fragment(None);
        }
        Error::Http(e)
    }
}

impl Client {
    /// For what others wrote: the token goes wherever it stands.
    pub(crate) fn hide(&self, text: &str) -> String {
        let text = without_secrets(text);
        match self.token().filter(|t| !t.is_empty()) {
            Some(token) => text.replace(&token, "…"),
            None => text,
        }
    }

    /// The start of an answer, for the log or an error.
    pub(crate) fn start_of(&self, body: &str, chars: usize) -> String {
        // (Looked through further than it is shown: half a token would not be found.)
        let body: String = body.chars().take(chars + 1000).collect();
        self.hide(&body).chars().take(chars).collect()
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let server = self.base_url().map(|u| u.origin().ascii_serialization());
        f.debug_struct("Client").field("server", &server).field("signed_in", &self.token().is_some()).finish_non_exhaustive()
    }
}

/// The generated types with a secret in them have no `Debug` of their own. When they are generated
/// again they get one, and this does not compile until it is taken out there.
macro_rules! debug_with_only {
    ($($name:ident { $($field:ident),* })*) => { $(
        impl fmt::Debug for models::$name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))$(.field(stringify!($field), &self.$field))*.finish_non_exhaustive()
            }
        }
    )* };
}
debug_with_only! {
    AuthenticateUserByName { username }
    AuthenticationInfo { id, device_id, device_name, app_name, app_version, user_id, user_name, is_active }
    AuthenticationResult { user, server_id }
    DeviceInfoDto { id, name, custom_name, app_name, app_version, last_user_id, last_user_name }
    QuickConnectDto {}
    QuickConnectResult { authenticated, code, device_id, device_name, app_name, app_version }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, DeviceInfo, Error, models};

    fn client() -> Client {
        let c = Client::new(DeviceInfo { client: "C".into(), device: "D".into(), device_id: "dev1".into(), version: "1".into() }).unwrap();
        c.set_base_url(crate::normalize_address("http://127.0.0.1:9/jf").unwrap());
        c.set_token(Some("tok123".into()));
        c
    }

    /// With everything it was caused by, as a log may print it.
    fn all_of(e: &Error) -> String {
        let (mut text, mut cause) = (format!("{e} {e:?}"), std::error::Error::source(e));
        while let Some(c) = cause {
            text += &format!(" {c} {c:?}");
            cause = c.source();
        }
        text
    }

    /// A server that answers every request with this.
    async fn answers(answer: String) -> Client {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let c = client();
        c.set_base_url(crate::normalize_address(&l.local_addr().unwrap().to_string()).unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s.read(&mut [0; 4096]).await;
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        c
    }

    #[test]
    fn names_of_secrets_stay_and_what_they_name_goes() {
        for (text, want) in [
            ("ws://h:8096/socket?ApiKey=tok123&deviceId=d", "ws://h:8096/socket?ApiKey=…&deviceId=d"),
            ("no answer from http://h/x?tag=a&api_key=tok123", "no answer from http://h/x?tag=a&api_key=…"),
            ("http://h/x?token=tok123#t", "http://h/x?token=…#t"),
            ("http://h/QuickConnect/Connect?secret=tok123", "http://h/QuickConnect/Connect?secret=…"),
            ("Client=\"C\", Token=\"tok123\", Version=\"1\"", "Client=\"C\", Token=\"…\", Version=\"1\""),
            (r#"{"AccessToken":"tok123","ServerId":"s"}"#, r#"{"AccessToken":"…","ServerId":"s"}"#),
            (r#"{"Secret": "tok123", "Code": "1"}"#, r#"{"Secret": "…", "Code": "1"}"#),
            (r#"{"Pw":"tok123"}"#, r#"{"Pw":"…"}"#),
            // Cut short.
            (r#"{"ServerId":"s","AccessToken":"tok1"#, r#"{"ServerId":"s","AccessToken":"…"#),
            ("Unexpected token < in JSON", "Unexpected token < in JSON"),
            ("nothing of the kind: ä", "nothing of the kind: ä"),
        ] {
            assert_eq!(without_secrets(text), want);
        }
    }

    #[tokio::test]
    async fn a_failed_request_names_the_address_without_its_query() {
        let c = client();
        for e in [
            c.get_bytes("http://127.0.0.1:9/jf/Items/1/Images/Primary?tag=a&ApiKey=tok123").await.unwrap_err(),
            c.open_download("http://127.0.0.1:9/jf/Items/1/Images/Primary?api_key=tok123", 0, None).await.unwrap_err(),
        ] {
            let text = all_of(&e);
            assert!(!text.contains("tok123"), "{text}");
            assert!(e.to_string().contains("http://127.0.0.1:9/jf/Items/1/Images/Primary"), "{e}");
        }
        let e = c.get_quick_connect_state("thesecret").await.unwrap_err();
        assert!(!all_of(&e).contains("thesecret"), "{e}");
    }

    /// A proxy may put the address it was asked for on its error page.
    #[tokio::test]
    async fn what_the_server_says_is_told_without_the_token() {
        let page = "Nothing at /x?ApiKey=tok123, nor for tok123.";
        let c = answers(format!("HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len())).await;
        for e in [c.get_public_system_info().await.unwrap_err(), c.open_download(&c.original_url("x"), 0, None).await.unwrap_err()] {
            assert_eq!(e.to_string(), "server returned 404 Not Found: Nothing at /x?ApiKey=…, nor for ….");
        }
    }

    #[test]
    fn debug_shows_no_token() {
        let c = client();
        let mut seen = vec![
            format!("{c:?}"),
            format!("{:?}", c.request(reqwest::Method::GET, "/Items", &[])),
            format!("{:?}", models::AuthenticationResult { access_token: Some("tok123".into()), ..Default::default() }),
            format!("{:?}", models::AuthenticationInfo { access_token: Some("tok123".into()), ..Default::default() }),
            format!("{:?}", models::DeviceInfoDto { access_token: Some("tok123".into()), ..Default::default() }),
            format!("{:?}", models::QuickConnectDto { secret: Some("tok123".into()) }),
            format!("{:?}", models::QuickConnectResult { secret: Some("tok123".into()), ..Default::default() }),
            format!("{:?}", models::AuthenticateUserByName { username: Some("demo".into()), pw: Some("tok123".into()) }),
        ];
        assert!(seen[0].contains("127.0.0.1:9"), "{}", seen[0]);
        seen.retain(|s| s.contains("tok123"));
        assert_eq!(seen, Vec::<String>::new());
    }
}
