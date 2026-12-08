//! The configuration of `handoff web` (section 14, Operation).
//!
//! It comes from five variables:
//!
//! - `HANDOFF_WEB_URL` is the address chats use. It must be `https`, except
//!   for `localhost`, and `handoff web` does not start without it.
//! - `HANDOFF_WEB_BIND` names the IPv4 address to listen on, `127.0.0.1`
//!   when it is not set.
//! - `HANDOFF_WEB_PORT` is the port, 8790 when it is not set.
//! - `HANDOFF_WEB_REDIRECTS` lists redirect addresses the operator accepts
//!   beside the built-in ones, separated by commas or white space.
//! - `HANDOFF_WEB_CARD_APPROVAL=off` turns the card's approval off.
//!
//! The redirect list is the whole of what a registration may name (section
//! 11, requirement 14: "a redirect address that is not on the list is
//! refused").

use std::ffi::OsString;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

use crate::hub_url::{HubUrl, HubUrlError};

/// The variable that names the address chats use.
pub const URL_VAR: &str = "HANDOFF_WEB_URL";
/// The variable that names the IPv4 address to listen on.
pub const BIND_VAR: &str = "HANDOFF_WEB_BIND";
/// The variable that names the port to listen on.
pub const PORT_VAR: &str = "HANDOFF_WEB_PORT";
/// The variable that lists the operator's redirect addresses.
pub const REDIRECTS_VAR: &str = "HANDOFF_WEB_REDIRECTS";
/// The variable that turns the card's approval off.
pub const CARD_APPROVAL_VAR: &str = "HANDOFF_WEB_CARD_APPROVAL";

/// Section 14: the port when `HANDOFF_WEB_PORT` is not set.
pub const DEFAULT_PORT: u16 = 8790;

/// Section 14, Connecting a chat: the redirect address of Claude.
pub const CLAUDE_REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";
/// Section 14, Connecting a chat: the fixed redirect address of ChatGPT.
pub const CHATGPT_REDIRECT: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
/// Section 14, Connecting a chat: an address under this one is ChatGPT's
/// redirect address for one connection.
pub const CHATGPT_REDIRECT_PREFIX: &str = "https://chatgpt.com/connector/oauth/";

/// The most redirect addresses the operator may list.
const MAX_OPERATOR_REDIRECTS: usize = 32;

/// Why `handoff web` does not start.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// `HANDOFF_WEB_URL` is not set.
    #[error(
        "HANDOFF_WEB_URL is not set. Set it to the address chats use, for example \
         https://handoff.example.com"
    )]
    NoUrl,
    /// A variable does not hold Unicode text.
    #[error("{0} is not Unicode text")]
    NotText(&'static str),
    /// `HANDOFF_WEB_URL` is not an address this front accepts.
    #[error(
        "HANDOFF_WEB_URL must be https://<host>[:port] and nothing more, and http:// only for \
         localhost ({0})"
    )]
    Url(&'static str),
    /// `HANDOFF_WEB_BIND` is not an IPv4 address.
    #[error("HANDOFF_WEB_BIND must be an IPv4 address, such as 127.0.0.1")]
    Bind,
    /// `HANDOFF_WEB_PORT` is not a port.
    #[error("HANDOFF_WEB_PORT must be a number from 0 to 65535")]
    Port,
    /// An entry of `HANDOFF_WEB_REDIRECTS` is not a redirect address.
    #[error(
        "entry {0} of HANDOFF_WEB_REDIRECTS is not a redirect address: each is https://..., or \
         http:// for localhost, without a fragment"
    )]
    Redirect(usize),
    /// `HANDOFF_WEB_REDIRECTS` lists too many addresses.
    #[error("HANDOFF_WEB_REDIRECTS lists more than 32 addresses")]
    TooManyRedirects,
    /// `HANDOFF_WEB_CARD_APPROVAL` is neither `on` nor `off`.
    #[error("HANDOFF_WEB_CARD_APPROVAL must be on or off")]
    CardApproval,
}

/// The address chats use: `https://<host>[:port]`, or `http://localhost`.
///
/// It is checked as a hub's URL is (section 11, requirement 11), because the
/// rule is the same: `https`, except for `localhost`, and a host and a port
/// and nothing more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebUrl(HubUrl);

impl WebUrl {
    /// Checks the address.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        HubUrl::parse(text.trim()).map(Self).map_err(|error| {
            ConfigError::Url(match error {
                HubUrlError::NotHttps => "it is not https",
                HubUrlError::Malformed(what) => what,
            })
        })
    }

    /// The address as text, without a trailing slash.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The address of something under it: `path` starts with `/`.
    pub fn at(&self, path: &str) -> String {
        format!("{}{path}", self.0.as_str())
    }

    /// The MCP endpoint, `<url>/mcp`, which is also the resource a token is
    /// for.
    pub fn mcp(&self) -> String {
        self.at("/mcp")
    }
}

impl fmt::Display for WebUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The configuration of one `handoff web`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebConfig {
    /// The address chats use.
    pub url: WebUrl,
    /// The IPv4 address to listen on.
    pub bind: Ipv4Addr,
    /// The port to listen on. With 0 the system picks one.
    pub port: u16,
    /// The redirect addresses the operator listed.
    pub redirects: Vec<String>,
    /// False when `HANDOFF_WEB_CARD_APPROVAL=off`: no token is given to a
    /// card, `handoff_approve` refuses, and the page is the only way.
    pub card_approval: bool,
}

impl WebConfig {
    /// The configuration for an address, with every other setting as it is
    /// when its variable is not set.
    pub fn for_url(url: WebUrl) -> Self {
        Self {
            url,
            bind: Ipv4Addr::LOCALHOST,
            port: DEFAULT_PORT,
            redirects: Vec::new(),
            card_approval: true,
        }
    }

    /// Reads the configuration from the environment of this process.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::resolve(|name| std::env::var_os(name))
    }

    /// Reads the configuration from `env`, which answers for a variable's
    /// name with its value.
    pub fn resolve(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, ConfigError> {
        let text = |name: &'static str| match env(name) {
            None => Ok(None),
            Some(value) => match value.into_string() {
                Ok(text) if text.trim().is_empty() => Ok(None),
                Ok(text) => Ok(Some(text)),
                Err(_) => Err(ConfigError::NotText(name)),
            },
        };
        let url = WebUrl::parse(&text(URL_VAR)?.ok_or(ConfigError::NoUrl)?)?;
        let bind = match text(BIND_VAR)? {
            None => Ipv4Addr::LOCALHOST,
            Some(bind) => bind.trim().parse().map_err(|_| ConfigError::Bind)?,
        };
        let port = match text(PORT_VAR)? {
            None => DEFAULT_PORT,
            Some(port) => {
                let port = port.trim();
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(ConfigError::Port);
                }
                port.parse().map_err(|_| ConfigError::Port)?
            }
        };
        let redirects = match text(REDIRECTS_VAR)? {
            None => Vec::new(),
            Some(listed) => operator_redirects(&listed)?,
        };
        let card_approval = match text(CARD_APPROVAL_VAR)? {
            None => true,
            Some(setting) => match setting.trim() {
                "on" => true,
                "off" => false,
                _ => return Err(ConfigError::CardApproval),
            },
        };
        Ok(Self {
            url,
            bind,
            port,
            redirects,
            card_approval,
        })
    }

    /// The address to listen on.
    pub fn listen_address(&self) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(self.bind, self.port))
    }

    /// True for a redirect address a registration may name (section 14,
    /// Connecting a chat): Claude's, ChatGPT's fixed one, an address under
    /// ChatGPT's per-connection one, or one the operator listed. Each is
    /// taken exactly as written: nothing is normalised, so nothing that only
    /// looks like one of them passes.
    pub fn accepts_redirect(&self, address: &str) -> bool {
        address == CLAUDE_REDIRECT
            || address == CHATGPT_REDIRECT
            || is_chatgpt_connection(address)
            || self.redirects.iter().any(|listed| listed == address)
    }
}

/// True for an address under `https://chatgpt.com/connector/oauth/`: that
/// prefix, and then one or more path segments of letters, digits, `-`, `.`,
/// `_` and `~`. No query, no fragment, no escape and no segment of dots, so
/// nothing after the prefix can lead anywhere else.
fn is_chatgpt_connection(address: &str) -> bool {
    let Some(rest) = address.strip_prefix(CHATGPT_REDIRECT_PREFIX) else {
        return false;
    };
    !rest.is_empty()
        && rest.len() <= 512
        && rest.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
        })
}

/// Reads `HANDOFF_WEB_REDIRECTS`: addresses separated by commas or white
/// space. Each must be an `https` address, or an `http` address of this
/// machine, without a fragment (OAuth 2.1 allows no other).
fn operator_redirects(listed: &str) -> Result<Vec<String>, ConfigError> {
    let mut redirects = Vec::new();
    for (index, entry) in listed
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter(|entry| !entry.is_empty())
        .enumerate()
    {
        if index >= MAX_OPERATOR_REDIRECTS {
            return Err(ConfigError::TooManyRedirects);
        }
        if !is_redirect_address(entry) {
            return Err(ConfigError::Redirect(index + 1));
        }
        redirects.push(entry.to_owned());
    }
    Ok(redirects)
}

/// True for text that can be a redirect address at all.
fn is_redirect_address(text: &str) -> bool {
    if text.len() > 2048 || text.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(text) else {
        return false;
    };
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let scheme_fits = url.scheme() == "https" || (url.scheme() == "http" && local);
    scheme_fits
        && url.host_str().is_some()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

/// The host of a redirect address, which the owner is shown before
/// connecting (section 14). Empty for text that is no address.
pub(crate) fn redirect_host(address: &str) -> String {
    reqwest::Url::parse(address)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    /// Section 14, Operation: the defaults, and "`handoff web` does not
    /// start without it".
    #[test]
    fn the_configuration_is_that_of_section_14() {
        assert_eq!(WebConfig::resolve(env(&[])), Err(ConfigError::NoUrl));
        assert_eq!(
            WebConfig::resolve(env(&[(URL_VAR, "  ")])),
            Err(ConfigError::NoUrl)
        );
        let config = WebConfig::resolve(env(&[(URL_VAR, "https://handoff.example.com")])).unwrap();
        assert_eq!(config.url.as_str(), "https://handoff.example.com");
        assert_eq!(config.url.mcp(), "https://handoff.example.com/mcp");
        assert_eq!(config.bind, Ipv4Addr::LOCALHOST);
        assert_eq!(config.port, 8790);
        assert_eq!(config.listen_address().to_string(), "127.0.0.1:8790");
        assert!(config.redirects.is_empty());
        assert!(config.card_approval);
        assert_eq!(config, WebConfig::for_url(config.url.clone()));

        let config = WebConfig::resolve(env(&[
            (URL_VAR, "https://handoff.example.com/"),
            (BIND_VAR, "0.0.0.0"),
            (PORT_VAR, "0"),
            (CARD_APPROVAL_VAR, "off"),
        ]))
        .unwrap();
        assert_eq!(config.url.as_str(), "https://handoff.example.com");
        assert_eq!(config.listen_address().to_string(), "0.0.0.0:0");
        assert!(!config.card_approval);
    }

    /// Section 14: "It must be `https`, except for `localhost`."
    #[test]
    fn the_address_must_be_https_except_for_localhost() {
        for good in [
            "https://handoff.example.com",
            "https://handoff.example.com:8443",
            "http://localhost",
            "http://localhost:8790",
            "https://localhost:8790",
        ] {
            assert!(WebUrl::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "http://handoff.example.com",
            "http://127.0.0.1:8790",
            "ftp://handoff.example.com",
            "handoff.example.com",
            "https://handoff.example.com/mcp",
            "https://user@handoff.example.com",
            "https://handoff.example.com?x=1",
            "",
        ] {
            assert!(
                matches!(WebUrl::parse(bad), Err(ConfigError::Url(_))),
                "{bad}"
            );
        }
        assert_eq!(
            WebUrl::parse("https://Handoff.Example.com/")
                .unwrap()
                .at("/approve/x"),
            "https://handoff.example.com/approve/x"
        );
    }

    #[test]
    fn a_setting_that_cannot_be_read_stops_the_start() {
        let url = (URL_VAR, "https://handoff.example.com");
        for (name, value, error) in [
            (BIND_VAR, "localhost", ConfigError::Bind),
            (BIND_VAR, "::1", ConfigError::Bind),
            (PORT_VAR, "65536", ConfigError::Port),
            (PORT_VAR, "-1", ConfigError::Port),
            (PORT_VAR, "+80", ConfigError::Port),
            (PORT_VAR, "http", ConfigError::Port),
            (CARD_APPROVAL_VAR, "no", ConfigError::CardApproval),
            (CARD_APPROVAL_VAR, "OFF", ConfigError::CardApproval),
            (
                REDIRECTS_VAR,
                "http://evil.example/cb",
                ConfigError::Redirect(1),
            ),
            (
                REDIRECTS_VAR,
                "https://one.example/cb, not-an-address",
                ConfigError::Redirect(2),
            ),
            (
                REDIRECTS_VAR,
                "https://one.example/cb#fragment",
                ConfigError::Redirect(1),
            ),
        ] {
            assert_eq!(
                WebConfig::resolve(env(&[url, (name, value)])),
                Err(error),
                "{name}={value}"
            );
        }
        let many = vec!["https://one.example/cb"; 33].join(",");
        assert_eq!(
            WebConfig::resolve(env(&[url, (REDIRECTS_VAR, &many)])),
            Err(ConfigError::TooManyRedirects)
        );
    }

    /// Section 14, Connecting a chat, and section 11, requirement 14: "a
    /// redirect address that is not on the list is refused".
    #[test]
    fn req_14_only_a_redirect_address_on_the_list_is_accepted() {
        let config = WebConfig::resolve(env(&[
            (URL_VAR, "https://handoff.example.com"),
            (
                REDIRECTS_VAR,
                "https://one.example/cb,http://localhost:3118/callback\n https://two.example/a?b=c",
            ),
        ]))
        .unwrap();
        assert_eq!(
            config.redirects,
            [
                "https://one.example/cb",
                "http://localhost:3118/callback",
                "https://two.example/a?b=c"
            ]
        );
        for accepted in [
            "https://claude.ai/api/mcp/auth_callback",
            "https://chatgpt.com/connector_platform_oauth_redirect",
            "https://chatgpt.com/connector/oauth/abc123",
            "https://chatgpt.com/connector/oauth/a-b_c.d~e/f",
            "https://one.example/cb",
            "http://localhost:3118/callback",
            "https://two.example/a?b=c",
        ] {
            assert!(config.accepts_redirect(accepted), "{accepted}");
        }
        for refused in [
            "",
            "https://claude.ai/api/mcp/auth_callback/",
            "https://claude.ai/api/mcp/auth_callback?x=1",
            "https://claude.ai/api/mcp/auth_callback#x",
            "https://CLAUDE.ai/api/mcp/auth_callback",
            "http://claude.ai/api/mcp/auth_callback",
            "https://claude.ai.evil.example/api/mcp/auth_callback",
            "https://evil.example/https://claude.ai/api/mcp/auth_callback",
            "https://chatgpt.com/connector_platform_oauth_redirect2",
            "https://chatgpt.com/connector/oauth/",
            "https://chatgpt.com/connector/oauth",
            "https://chatgpt.com/connector/oauth/../../evil",
            "https://chatgpt.com/connector/oauth/a/../b",
            "https://chatgpt.com/connector/oauth/a//b",
            "https://chatgpt.com/connector/oauth/a?next=https://evil.example",
            "https://chatgpt.com/connector/oauth/a#b",
            "https://chatgpt.com/connector/oauth/a%2f..%2f..",
            "https://chatgpt.com/connector/oauth/a\\b",
            "https://chatgpt.com.evil.example/connector/oauth/a",
            "https://one.example/cb/",
            "https://one.example/CB",
            "http://localhost:3119/callback",
            "https://two.example/a",
            "https://evil.example/cb",
            "javascript:alert(1)",
        ] {
            assert!(!config.accepts_redirect(refused), "{refused}");
        }
        // Without the variable, only the built-in ones.
        let plain = WebConfig::for_url(config.url.clone());
        assert!(plain.accepts_redirect(CLAUDE_REDIRECT));
        assert!(!plain.accepts_redirect("https://one.example/cb"));
    }

    #[test]
    fn the_host_of_a_redirect_address_is_what_the_owner_is_shown() {
        assert_eq!(redirect_host(CLAUDE_REDIRECT), "claude.ai");
        assert_eq!(redirect_host(CHATGPT_REDIRECT), "chatgpt.com");
        assert_eq!(redirect_host("http://localhost:3118/callback"), "localhost");
        assert_eq!(redirect_host("not an address"), "");
    }
}
