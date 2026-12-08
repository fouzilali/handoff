//! The hub's URL (section 4 on the hub part of an address, and section 11,
//! requirement 11).
//!
//! Every request this client makes goes to one hub, named by one URL. The URL
//! is checked once, here, and everything else is built from the checked
//! value: the address of each endpoint, the address of the WebSocket, and the
//! `<hub>` of every address on that hub.

use std::fmt;
use std::str::FromStr;

use handoff_core::ids::{Address, Handle};
use serde::{Deserialize, Serialize};

/// The environment variable that names the hub (section 9). `init` takes the
/// hub's URL from it, and for every later command it overrides the URL in
/// `config.json`.
pub const HUB_VAR: &str = "HANDOFF_HUB";

/// The path of the WebSocket of section 8. The `auth` frame is signed as a
/// `GET` of this path.
pub(crate) const STREAM_PATH: &str = "/v1/stream";

/// Why a hub URL was refused. The text never repeats the URL, which a person
/// may have pasted with a password in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HubUrlError {
    /// Section 11, requirement 11: the client refuses a hub URL that is not
    /// `https`, except `localhost`.
    #[error("the hub URL must start with https:// (http:// is accepted only for localhost)")]
    NotHttps,
    /// The URL is not a scheme, a host and an optional port, and nothing more.
    #[error("the hub URL must be https://<host>[:port] and nothing more: {0}")]
    Malformed(&'static str),
}

/// A checked hub URL: `https://<host>[:port]`, or `http://localhost[:port]`.
///
/// The value is kept in one spelling: scheme and host in lower case, no
/// trailing slash, and no port when it is the scheme's own (443 for `https`,
/// 80 for `http`). Two values are equal exactly when they name the same hub.
///
/// In JSON it is the URL as text, and it is checked again when read, so a
/// configuration file edited by hand cannot name a hub this type would refuse.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HubUrl {
    /// The URL in its one spelling.
    text: String,
    /// The host, which is also the `<hub>` of an address.
    domain: String,
    /// True for `https`, false for `http://localhost`.
    https: bool,
}

impl HubUrl {
    /// Checks a hub URL.
    ///
    /// Accepted: `https://<host>[:port]` for any host that can be the hub part
    /// of an address (1 to 253 characters from `a-z`, `0-9`, `.` and `-`), and
    /// `http://` only when the host is exactly `localhost`. The scheme and
    /// the host may be written in either case. One trailing `/` is dropped.
    ///
    /// Refused: every other scheme, `http` to any other host (`127.0.0.1`,
    /// `[::1]` and `localhost.example` included), user info, a path, a query
    /// and a fragment.
    pub fn parse(text: &str) -> Result<Self, HubUrlError> {
        let (scheme, rest) = text.split_once("://").ok_or(HubUrlError::NotHttps)?;
        let https = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return Err(HubUrlError::NotHttps);
        };

        // What is left may only be a host and a port.
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.contains('@') {
            return Err(HubUrlError::Malformed("it holds user info"));
        }
        if rest.contains(['/', '?', '#']) {
            return Err(HubUrlError::Malformed(
                "it holds a path, a query or a fragment",
            ));
        }
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        };
        let host = host.to_ascii_lowercase();

        // Requirement 11. Only the name `localhost` is exempt: an address
        // such as 127.0.0.1 or [::1] is not, and neither is a longer name.
        if !https && host != "localhost" {
            return Err(HubUrlError::NotHttps);
        }
        // The host is the hub part of every address on this hub, so it
        // follows the same rule (section 5).
        let is_hub_name = (1..=253).contains(&host.len())
            && host
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
        if !is_hub_name {
            return Err(HubUrlError::Malformed(
                "the host must be 1 to 253 characters from a-z, 0-9, . and -",
            ));
        }

        let default_port: u16 = if https { 443 } else { 80 };
        let port = match port {
            None => default_port,
            Some(digits) => {
                let bad = HubUrlError::Malformed("the port must be a number from 1 to 65535");
                if digits.is_empty()
                    || digits.len() > 5
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(bad);
                }
                match digits.parse::<u16>() {
                    Ok(port) if port != 0 => port,
                    _ => return Err(bad),
                }
            }
        };

        let scheme = if https { "https" } else { "http" };
        let text = if port == default_port {
            format!("{scheme}://{host}")
        } else {
            format!("{scheme}://{host}:{port}")
        };

        // The HTTP library must read the same host out of this text as was
        // checked above. It rewrites some spellings of an IPv4 address, such
        // as `2130706433`, and those are refused here.
        let same = reqwest::Url::parse(&text).is_ok_and(|seen| {
            seen.scheme() == scheme
                && seen.host_str() == Some(host.as_str())
                && seen.port_or_known_default() == Some(port)
                && seen.username().is_empty()
                && seen.password().is_none()
                && seen.path() == "/"
                && seen.query().is_none()
                && seen.fragment().is_none()
        });
        if !same {
            return Err(HubUrlError::Malformed(
                "the host is not a name the HTTP library reads the same way",
            ));
        }

        Ok(Self {
            text,
            domain: host,
            https,
        })
    }

    /// The host name without the port, in lower case. This is the `<hub>` of
    /// every address on this hub, and the hub's own `HANDOFF_DOMAIN`
    /// (section 4).
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// The full address of an account on this hub: `handle@<hub>`.
    pub fn address(&self, handle: &Handle) -> Address {
        Address::new(handle.clone(), &self.domain)
            .expect("the host was checked against the rule for the hub part of an address")
    }

    /// The URL as text, without a trailing slash: `https://hub.example`.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// True when requests travel over TLS. False only for `http://localhost`.
    pub fn is_https(&self) -> bool {
        self.https
    }

    /// The URL of one endpoint. `path_and_query` is the part a request is
    /// signed over (section 6), such as `/v1/messages?box=inbox`.
    ///
    /// The result always has a `/` right after the host and port, so nothing
    /// in `path_and_query` can change which host the request goes to.
    pub fn url_for(&self, path_and_query: &str) -> String {
        let separator = if path_and_query.starts_with('/') {
            ""
        } else {
            "/"
        };
        format!("{}{separator}{path_and_query}", self.text)
    }

    /// The URL of the WebSocket of section 8: `wss://<host>[:port]/v1/stream`,
    /// or `ws://localhost[:port]/v1/stream` for a hub on `http://localhost`.
    pub fn stream_url(&self) -> String {
        let (scheme, authority) = if self.https {
            ("wss", &self.text["https://".len()..])
        } else {
            ("ws", &self.text["http://".len()..])
        };
        format!("{scheme}://{authority}{STREAM_PATH}")
    }
}

impl fmt::Display for HubUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl FromStr for HubUrl {
    type Err = HubUrlError;

    fn from_str(text: &str) -> Result<Self, HubUrlError> {
        Self::parse(text)
    }
}

impl TryFrom<String> for HubUrl {
    type Error = HubUrlError;

    fn try_from(text: String) -> Result<Self, HubUrlError> {
        Self::parse(&text)
    }
}

impl From<HubUrl> for String {
    fn from(url: HubUrl) -> Self {
        url.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> HubUrl {
        match HubUrl::parse(text) {
            Ok(url) => url,
            Err(error) => panic!("{text:?} should be accepted, but: {error}"),
        }
    }

    #[test]
    fn the_variable_that_names_the_hub_is_handoff_hub() {
        // Section 9, Rules. The name is fixed.
        assert_eq!(HUB_VAR, "HANDOFF_HUB");
    }

    #[test]
    fn req_11_https_is_accepted_for_any_host() {
        for (given, kept, domain) in [
            ("https://hub.example", "https://hub.example", "hub.example"),
            (
                "https://hub.example:8443",
                "https://hub.example:8443",
                "hub.example",
            ),
            ("https://hub.example/", "https://hub.example", "hub.example"),
            (
                "https://hub.example:8443/",
                "https://hub.example:8443",
                "hub.example",
            ),
            ("https://localhost", "https://localhost", "localhost"),
            (
                "https://localhost:8787",
                "https://localhost:8787",
                "localhost",
            ),
            (
                "https://a-b.c0.example",
                "https://a-b.c0.example",
                "a-b.c0.example",
            ),
            (
                "https://192.0.2.7:8443",
                "https://192.0.2.7:8443",
                "192.0.2.7",
            ),
            ("https://127.0.0.1", "https://127.0.0.1", "127.0.0.1"),
            (
                "https://xn--bcher-kva.example",
                "https://xn--bcher-kva.example",
                "xn--bcher-kva.example",
            ),
        ] {
            let url = parsed(given);
            assert_eq!(url.as_str(), kept, "{given}");
            assert_eq!(url.domain(), domain, "{given}");
            assert!(url.is_https(), "{given}");
        }
    }

    #[test]
    fn req_11_http_is_accepted_for_localhost() {
        for (given, kept) in [
            ("http://localhost", "http://localhost"),
            ("http://localhost:8787", "http://localhost:8787"),
            ("http://localhost:8787/", "http://localhost:8787"),
            ("http://localhost/", "http://localhost"),
            ("HTTP://LOCALHOST:8787", "http://localhost:8787"),
        ] {
            let url = parsed(given);
            assert_eq!(url.as_str(), kept, "{given}");
            assert_eq!(url.domain(), "localhost", "{given}");
            assert!(!url.is_https(), "{given}");
        }
    }

    #[test]
    fn req_11_http_to_any_host_but_localhost_is_refused() {
        for refused in [
            "http://hub.example",
            "http://hub.example:8787",
            "http://127.0.0.1",
            "http://127.0.0.1:8787",
            "http://[::1]",
            "http://[::1]:8787",
            "http://0.0.0.0:8787",
            "http://localhost.example",
            "http://localhost.example:8787",
            "http://localhost.",
            "http://sub.localhost",
            "http://localhostx",
            "http://xlocalhost:8787",
            "http://local-host",
            "http://",
            "http:///",
        ] {
            assert_eq!(
                HubUrl::parse(refused),
                Err(HubUrlError::NotHttps),
                "{refused}"
            );
        }
    }

    #[test]
    fn req_11_http_urls_that_only_look_like_localhost_are_refused() {
        // Each of these reaches another host, or could with a lenient parser.
        for refused in [
            "http://localhost@hub.example",
            "http://localhost:8787@hub.example",
            "http://localhost:pw@hub.example:8787",
            "http://hub.example#@localhost",
            "http://hub.example/localhost",
            "http://hub.example?localhost",
            "http://localhost\\@hub.example",
            "http://localhost%2ehub.example",
            "http://localhost\u{ff0e}hub.example",
            "http://localhost hub.example",
            "http://localhost\t",
            "http://localhost\n",
            " http://localhost",
            "http://localhost ",
        ] {
            assert!(HubUrl::parse(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn req_11_every_scheme_but_https_is_refused() {
        for refused in [
            "",
            "hub.example",
            "hub.example:8787",
            "localhost:8787",
            "//hub.example",
            "://hub.example",
            "ws://hub.example",
            "wss://hub.example",
            "ftp://hub.example",
            "file:///etc/passwd",
            "httpss://hub.example",
            " https://hub.example",
            "https ://hub.example",
            "https:hub.example",
            "https:/hub.example",
            "https//hub.example",
            "javascript://hub.example",
            "unix:///var/run/hub.sock",
        ] {
            assert_eq!(
                HubUrl::parse(refused),
                Err(HubUrlError::NotHttps),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn req_11_a_path_query_fragment_or_user_info_is_refused() {
        for refused in [
            "https://hub.example/v1",
            "https://hub.example/v1/",
            "https://hub.example//",
            "https://hub.example/.",
            "https://hub.example?x=1",
            "https://hub.example/?x=1",
            "https://hub.example#top",
            "https://hub.example/#top",
            "https://user@hub.example",
            "https://user:password@hub.example",
            "https://@hub.example",
            "http://localhost:8787/v1",
            "http://localhost:8787?x",
            "http://localhost:8787#x",
            "http://user@localhost:8787",
        ] {
            assert!(
                matches!(HubUrl::parse(refused), Err(HubUrlError::Malformed(_))),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn req_11_a_host_that_cannot_be_a_hub_name_is_refused() {
        let long = format!("https://{}", "a".repeat(254));
        for refused in [
            "https://",
            "https:///",
            "https://:8443",
            "https://hub_example",
            "https://hub example",
            "https://hub.example ",
            "https:// hub.example",
            "https://hub.example\n",
            "https://b\u{fc}cher.example",
            "https://hub%2eexample",
            "https://hub.example\\",
            "https://[2001:db8::1]",
            "https://[2001:db8::1]:8443",
            "https://[::1]",
            // Spellings of an IPv4 address that the HTTP library would rewrite.
            "https://2130706433",
            "https://0x7f.1",
            "https://127.1",
            long.as_str(),
        ] {
            assert!(
                matches!(HubUrl::parse(refused), Err(HubUrlError::Malformed(_))),
                "{refused:?}"
            );
        }
        let longest = format!("https://{}", "a".repeat(253));
        assert_eq!(parsed(&longest).domain().len(), 253);
    }

    #[test]
    fn req_11_a_port_must_be_a_number_from_1_to_65535() {
        for refused in [
            "https://hub.example:",
            "https://hub.example:0",
            "https://hub.example:65536",
            "https://hub.example:99999",
            "https://hub.example:123456",
            "https://hub.example:+443",
            "https://hub.example:-1",
            "https://hub.example:44a",
            "https://hub.example:4 43",
            "https://hub.example:443:443",
            "http://localhost:",
            "http://localhost:0",
            "http://localhost:http",
        ] {
            assert!(
                matches!(HubUrl::parse(refused), Err(HubUrlError::Malformed(_))),
                "{refused:?}"
            );
        }
        assert_eq!(
            parsed("https://hub.example:1").as_str(),
            "https://hub.example:1"
        );
        assert_eq!(
            parsed("https://hub.example:65535").as_str(),
            "https://hub.example:65535"
        );
    }

    #[test]
    fn one_hub_has_one_spelling() {
        // Scheme and host in lower case, and no port that the scheme implies.
        for (given, kept) in [
            ("HTTPS://Hub.Example", "https://hub.example"),
            ("https://HUB.EXAMPLE:8443/", "https://hub.example:8443"),
            ("https://hub.example:443", "https://hub.example"),
            ("https://hub.example:0443", "https://hub.example"),
            ("http://localhost:80", "http://localhost"),
            ("https://hub.example:80", "https://hub.example:80"),
            ("http://localhost:443", "http://localhost:443"),
            ("https://hub.example:08443", "https://hub.example:8443"),
        ] {
            assert_eq!(parsed(given).as_str(), kept, "{given}");
        }
        assert_eq!(
            parsed("https://Hub.Example/"),
            parsed("https://hub.example")
        );
        assert_eq!(
            parsed("https://hub.example:443"),
            parsed("https://hub.example")
        );
        assert_ne!(
            parsed("https://hub.example:8443"),
            parsed("https://hub.example")
        );
        assert_ne!(parsed("https://localhost"), parsed("http://localhost"));
    }

    #[test]
    fn the_domain_is_the_host_without_the_port_and_makes_addresses() {
        // Section 4: the <hub> in an address is the host name in the hub's
        // URL, without a port.
        let url = parsed("https://Hub.Example:8443");
        assert_eq!(url.domain(), "hub.example");
        let handle = Handle::parse("finley").unwrap();
        assert_eq!(url.address(&handle).to_string(), "finley@hub.example");
        assert_eq!(
            url.address(&handle),
            Address::parse("finley@hub.example").unwrap()
        );

        let local = parsed("http://localhost:8787");
        assert_eq!(local.address(&handle).to_string(), "finley@localhost");
    }

    #[test]
    fn url_for_joins_the_hub_and_a_path() {
        let url = parsed("https://hub.example:8443/");
        assert_eq!(
            url.url_for("/v1/contacts"),
            "https://hub.example:8443/v1/contacts"
        );
        assert_eq!(
            url.url_for("/v1/messages?box=inbox&after=42"),
            "https://hub.example:8443/v1/messages?box=inbox&after=42"
        );
        assert_eq!(
            parsed("http://localhost:8787").url_for("/v1/accounts"),
            "http://localhost:8787/v1/accounts"
        );
    }

    #[test]
    fn req_11_url_for_cannot_be_made_to_name_another_host() {
        let url = parsed("https://hub.example");
        for path in [
            "evil.example/v1",
            ".evil.example",
            "@evil.example/",
            ":8443@evil.example/",
            "",
        ] {
            let built = url.url_for(path);
            assert!(
                built.starts_with("https://hub.example/"),
                "{path:?} gave {built}"
            );
            let seen = reqwest::Url::parse(&built).unwrap();
            assert_eq!(seen.host_str(), Some("hub.example"), "{built}");
            assert_eq!(seen.scheme(), "https", "{built}");
            assert_eq!(seen.username(), "", "{built}");
        }
    }

    #[test]
    fn stream_url_is_the_websocket_of_section_8() {
        assert_eq!(
            parsed("https://hub.example").stream_url(),
            "wss://hub.example/v1/stream"
        );
        assert_eq!(
            parsed("https://hub.example:8443").stream_url(),
            "wss://hub.example:8443/v1/stream"
        );
        assert_eq!(
            parsed("http://localhost:8787").stream_url(),
            "ws://localhost:8787/v1/stream"
        );
        assert_eq!(
            parsed("http://localhost").stream_url(),
            "ws://localhost/v1/stream"
        );
        // TLS is kept for a hub on localhost that asks for it.
        assert_eq!(
            parsed("https://localhost:8787").stream_url(),
            "wss://localhost:8787/v1/stream"
        );
    }

    #[test]
    fn req_11_the_http_library_reads_the_same_scheme_host_and_port() {
        // What this type calls the host is what the request goes to.
        for (given, host, port) in [
            ("https://hub.example", "hub.example", 443),
            ("https://Hub.Example:8443/", "hub.example", 8443),
            ("https://192.0.2.7", "192.0.2.7", 443),
            ("http://localhost:8787", "localhost", 8787),
            ("http://localhost", "localhost", 80),
        ] {
            let url = parsed(given);
            for built in [
                url.as_str().to_owned(),
                url.url_for("/v1/sessions"),
                url.stream_url(),
            ] {
                let seen = reqwest::Url::parse(&built).unwrap();
                assert_eq!(seen.host_str(), Some(host), "{built}");
                assert_eq!(seen.port_or_known_default(), Some(port), "{built}");
                let secure = matches!(seen.scheme(), "https" | "wss");
                assert_eq!(secure, url.is_https(), "{built}");
                assert_eq!(seen.username(), "", "{built}");
                assert_eq!(seen.password(), None, "{built}");
            }
        }
    }

    #[test]
    fn req_11_a_saved_url_is_checked_again_when_it_is_read() {
        let url = parsed("https://hub.example:8443");
        let json = serde_json::to_string(&url).unwrap();
        assert_eq!(json, "\"https://hub.example:8443\"");
        assert_eq!(serde_json::from_str::<HubUrl>(&json).unwrap(), url);
        assert_eq!(
            serde_json::from_str::<HubUrl>("\"http://localhost:8787/\"").unwrap(),
            parsed("http://localhost:8787")
        );
        for refused in [
            "\"http://hub.example\"",
            "\"http://127.0.0.1:8787\"",
            "\"https://hub.example/path\"",
            "\"hub.example\"",
            "42",
        ] {
            assert!(
                serde_json::from_str::<HubUrl>(refused).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn it_parses_from_a_string_and_prints_as_one() {
        let url: HubUrl = "https://hub.example/".parse().unwrap();
        assert_eq!(url.to_string(), "https://hub.example");
        assert_eq!(String::from(url), "https://hub.example");
        assert!("http://hub.example".parse::<HubUrl>().is_err());
    }

    #[test]
    fn an_error_never_repeats_the_url() {
        for bad in [
            "https://user:hunter2secret@hub.example",
            "http://hunter2secret.example",
            "https://hub.example/hunter2secret",
            "hunter2secret",
        ] {
            let error = HubUrl::parse(bad).unwrap_err();
            assert!(!error.to_string().contains("hunter2secret"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2secret"), "{error:?}");
        }
    }
}
