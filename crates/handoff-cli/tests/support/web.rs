//! A chat's connector and its owner's browser, for the tests of the web
//! device (section 14).
//!
//! A test file includes this file by its path:
//!
//! ```ignore
//! #[path = "support/web.rs"]
//! mod web;
//! ```
//!
//! - [`Wire`] is the network between the testers and a web device. A web
//!   device is told the address chats use, and listens without TLS behind a
//!   proxy that the operator puts in front. Here the wire is that proxy: a
//!   request to the public address goes to where the device listens. A
//!   request to any other site is a fault of the test.
//! - [`Browser`] is the owner's browser: it keeps the cookie it is given,
//!   sends it back, follows no redirect by itself and runs no script.
//! - [`Connector`] does what a chat's connector does, as Claude's and
//!   ChatGPT's documentation of 1 December 2026 describe it: it learns
//!   where the metadata is from the `401`, registers itself, sends the
//!   owner's browser to the authorize page with a PKCE challenge, exchanges
//!   the code, and then speaks JSON-RPC over Streamable HTTP with its
//!   token.
//!
//! Everything is called from a plain test function. Nothing here knows
//! anything about the device but what it is told over HTTP.

#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use handoff_core::encoding::b64_encode;
use handoff_core::sodium;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

/// The redirect address of Claude, which every web device accepts.
pub const CLAUDE_REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";

/// The headers section 14 puts on every page.
pub const CONTENT_SECURITY_POLICY: &str =
    "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'";

/// How long one request may take.
const REQUEST_WAIT: Duration = Duration::from_secs(60);

/// An answer of the web device.
#[derive(Clone, Debug)]
pub struct Reply {
    /// The status.
    pub status: u16,
    /// Every header, with its name in lower case.
    pub headers: Vec<(String, String)>,
    /// The body, as text.
    pub body: String,
}

impl Reply {
    /// The value of a header, when there is exactly one.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut values = self.headers.iter().filter(|(key, _)| key == name);
        let first = values.next()?;
        values.next().is_none().then_some(first.1.as_str())
    }

    /// Every value of a header.
    pub fn headers_named(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// The body as JSON.
    #[track_caller]
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|error| panic!("not JSON ({error}): {self:?}"))
    }

    /// The value of a hidden field of the page's form.
    pub fn hidden(&self, name: &str) -> Option<String> {
        let marker = format!("name=\"{name}\" value=\"");
        let (_, rest) = self.body.split_once(&marker)?;
        let (value, _) = rest.split_once('"')?;
        Some(unescape(value))
    }

    /// Every hidden field of the page's form, in order.
    pub fn hidden_fields(&self) -> Vec<(String, String)> {
        let mut fields = Vec::new();
        let mut rest = self.body.as_str();
        while let Some((_, after)) = rest.split_once("<input type=\"hidden\" name=\"") {
            let Some((name, after)) = after.split_once("\" value=\"") else {
                break;
            };
            let Some((value, after)) = after.split_once('"') else {
                break;
            };
            fields.push((name.to_owned(), unescape(value)));
            rest = after;
        }
        fields
    }

    /// Where a page that sends the browser on sends it: the address of its
    /// `refresh`.
    pub fn sends_on_to(&self) -> Option<String> {
        let (_, rest) = self
            .body
            .split_once("<meta http-equiv=\"refresh\" content=\"0;url=")?;
        let (address, _) = rest.split_once('"')?;
        Some(unescape(address))
    }

    /// True when the answer carries the two headers that keep a page out of
    /// a frame (section 14).
    pub fn cannot_be_framed(&self) -> bool {
        self.header("content-security-policy") == Some(CONTENT_SECURITY_POLICY)
            && self.header("x-frame-options") == Some("DENY")
    }
}

/// Text of a page, read back as plain text.
pub fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// A form body, or a query: `name=value` pairs, percent-encoded.
pub fn encoded(fields: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://x.invalid/").unwrap();
    url.query_pairs_mut().extend_pairs(fields);
    url.query().unwrap_or_default().to_owned()
}

/// The value of a parameter in the query of an address.
pub fn query_value(address: &str, name: &str) -> Option<String> {
    reqwest::Url::parse(address)
        .ok()?
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The network between the testers and one web device.
#[derive(Clone)]
pub struct Wire {
    runtime: Arc<Runtime>,
    http: reqwest::Client,
    /// The address chats use: `HANDOFF_WEB_URL`.
    pub public: String,
    /// Where the device listens: `http://127.0.0.1:<port>`.
    pub actual: String,
}

impl Wire {
    /// The wire to a device that is told `public` and listens on `actual`.
    pub fn new(public: &str, actual: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(REQUEST_WAIT)
            .build()
            .unwrap();
        Self {
            runtime: Arc::new(runtime),
            http,
            public: public.trim_end_matches('/').to_owned(),
            actual: actual.trim_end_matches('/').to_owned(),
        }
    }

    /// Where a request to `address` goes: a path, or an address under the
    /// public one, goes to the device. Anything else goes nowhere.
    #[track_caller]
    fn route(&self, address: &str) -> String {
        if address.starts_with('/') {
            return format!("{}{address}", self.actual);
        }
        match address.strip_prefix(&self.public) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') => {
                format!("{}{rest}", self.actual)
            }
            _ => panic!("a request to {address}, which is not the web device"),
        }
    }

    /// Sends one request and reads its answer.
    #[track_caller]
    pub fn send(
        &self,
        method: &str,
        address: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Reply {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut request = self.http.request(method, self.route(address));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request.body(body.to_owned());
        }
        let answered = self.runtime.block_on(async {
            let response = request.send().await?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str().to_owned(),
                        String::from_utf8_lossy(value.as_bytes()).into_owned(),
                    )
                })
                .collect();
            let body = response.text().await?;
            Ok::<_, reqwest::Error>(Reply {
                status,
                headers,
                body,
            })
        });
        answered.unwrap_or_else(|error| panic!("the request to {address} failed: {error}"))
    }

    /// `GET`.
    #[track_caller]
    pub fn get(&self, address: &str, headers: &[(&str, &str)]) -> Reply {
        self.send("GET", address, headers, None)
    }

    /// `POST` of a form.
    #[track_caller]
    pub fn post_form(
        &self,
        address: &str,
        headers: &[(&str, &str)],
        fields: &[(&str, &str)],
    ) -> Reply {
        let mut all = vec![("content-type", "application/x-www-form-urlencoded")];
        all.extend_from_slice(headers);
        self.send("POST", address, &all, Some(&encoded(fields)))
    }

    /// `POST` of JSON.
    #[track_caller]
    pub fn post_json(&self, address: &str, headers: &[(&str, &str)], body: &Value) -> Reply {
        let mut all = vec![("content-type", "application/json")];
        all.extend_from_slice(headers);
        self.send("POST", address, &all, Some(&body.to_string()))
    }
}

/// The owner's browser.
pub struct Browser {
    wire: Wire,
    /// The cookie it holds: the value of `handoff_web`.
    pub cookie: Option<String>,
    /// The last `Set-Cookie` line it was sent.
    pub last_set_cookie: Option<String>,
}

impl Browser {
    /// A browser that has never been to the device.
    pub fn new(wire: &Wire) -> Self {
        Self {
            wire: wire.clone(),
            cookie: None,
            last_set_cookie: None,
        }
    }

    /// Keeps the cookie an answer sets. It treats the device as a browser
    /// treats a site it reached over `https`: the proxy in front of the
    /// device is where TLS ends.
    fn keep(&mut self, reply: &Reply) {
        for line in reply.headers_named("set-cookie") {
            if let Some(rest) = line.strip_prefix("handoff_web=") {
                let value = rest.split(';').next().unwrap_or_default();
                self.cookie = Some(value.to_owned());
                self.last_set_cookie = Some(line.to_owned());
            }
        }
    }

    fn cookie_line(&self) -> Option<String> {
        self.cookie
            .as_ref()
            .map(|value| format!("handoff_web={value}"))
    }

    /// Opens a page.
    #[track_caller]
    pub fn open(&mut self, address: &str) -> Reply {
        let cookie = self.cookie_line();
        let headers: Vec<(&str, &str)> = cookie
            .iter()
            .map(|line| ("cookie", line.as_str()))
            .collect();
        let reply = self.wire.get(address, &headers);
        self.keep(&reply);
        reply
    }

    /// Submits a form of a page of the device.
    #[track_caller]
    pub fn submit(&mut self, action: &str, fields: &[(&str, &str)]) -> Reply {
        let cookie = self.cookie_line();
        let headers: Vec<(&str, &str)> = cookie
            .iter()
            .map(|line| ("cookie", line.as_str()))
            .collect();
        let reply = self.wire.post_form(action, &headers, fields);
        self.keep(&reply);
        reply
    }

    /// Signs in on the sign-in page `page` with `code`, and goes on to
    /// where the sign-in leads. Returns the page it ends on.
    #[track_caller]
    pub fn sign_in(&mut self, page: &Reply, code: &str) -> Reply {
        let token = page.hidden("token").expect("the sign-in form has a token");
        let next = page.hidden("next").unwrap_or_default();
        let answer = self.submit(
            "/signin",
            &[("token", &token), ("next", &next), ("code", code)],
        );
        match answer.header("location").map(str::to_owned) {
            Some(next) if answer.status == 303 => self.open(&next),
            _ => answer,
        }
    }

    /// Opens a page that needs the owner, and signs in when it asks for the
    /// code. `code` is asked for a code only then.
    #[track_caller]
    pub fn open_as_owner(&mut self, address: &str, code: impl FnOnce() -> String) -> Reply {
        let page = self.open(address);
        if is_sign_in(&page) {
            let code = code();
            self.sign_in(&page, &code)
        } else {
            page
        }
    }
}

/// True for the page that asks for the owner's code.
pub fn is_sign_in(page: &Reply) -> bool {
    page.body
        .contains("<form method=\"post\" action=\"/signin\">")
}

/// A PKCE verifier and its `S256` challenge, made as a client makes them.
pub fn pkce() -> (String, String) {
    let verifier = b64_encode(&sodium::random_array::<32>());
    let challenge = b64_encode(&sodium::sha256(verifier.as_bytes()));
    (verifier, challenge)
}

/// What a connector learned from the two metadata documents.
#[derive(Clone, Debug)]
pub struct Discovered {
    /// The address of the protected resource metadata, from the `401`.
    pub resource_metadata: String,
    /// The resource: the MCP endpoint.
    pub resource: String,
    /// The issuer.
    pub issuer: String,
    /// The authorization endpoint.
    pub authorization_endpoint: String,
    /// The token endpoint.
    pub token_endpoint: String,
    /// The registration endpoint.
    pub registration_endpoint: String,
    /// The authorization server's metadata, whole.
    pub server: Value,
}

/// A chat's connector.
pub struct Connector {
    wire: Wire,
    /// The MCP endpoint, as the person entered it in the chat.
    pub endpoint: String,
    /// What discovery found.
    pub discovered: Discovered,
    /// The client id the registration gave.
    pub client_id: String,
    /// The redirect address it registered.
    pub redirect: String,
    /// The access token it holds.
    pub access_token: String,
    /// The refresh token it holds.
    pub refresh_token: String,
    next_id: u64,
}

/// What a tool call came to.
#[derive(Clone, Debug)]
pub struct Called {
    /// The text of the result.
    pub text: String,
    /// Whether it is an error result.
    pub is_error: bool,
    /// The structured content, when there is some.
    pub structured: Option<Value>,
    /// The result's `_meta`, when there is one.
    pub meta: Option<Value>,
    /// The whole result.
    pub result: Value,
}

impl Connector {
    /// Step 1 to 3 of connecting: calls the endpoint without a token, and
    /// follows the `401` to the two metadata documents.
    #[track_caller]
    pub fn discover(wire: &Wire) -> Discovered {
        let endpoint = format!("{}/mcp", wire.public);
        let unauthorized = wire.post_json(
            &endpoint,
            &[("accept", "application/json, text/event-stream")],
            &initialize_request(1),
        );
        assert_eq!(unauthorized.status, 401, "{unauthorized:?}");
        let challenge = unauthorized
            .header("www-authenticate")
            .expect("a 401 says where the metadata is");
        let resource_metadata = challenge
            .strip_prefix("Bearer resource_metadata=\"")
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or_else(|| panic!("the challenge is {challenge:?}"))
            .to_owned();

        let resource = wire.get(&resource_metadata, &[]);
        assert_eq!(resource.status, 200, "{resource:?}");
        let resource = resource.json();
        // Claude: the `resource` "must equal the URL as the user enters it".
        assert_eq!(resource["resource"], endpoint);
        // Claude "uses the first entry".
        let issuer = resource["authorization_servers"][0]
            .as_str()
            .expect("an authorization server")
            .to_owned();
        let server = wire.get(
            &format!("{issuer}/.well-known/oauth-authorization-server"),
            &[],
        );
        assert_eq!(server.status, 200, "{server:?}");
        let server = server.json();
        let text = |name: &str| {
            server[name]
                .as_str()
                .unwrap_or_else(|| panic!("the metadata names no {name}: {server}"))
                .to_owned()
        };
        Discovered {
            resource_metadata,
            resource: endpoint,
            issuer,
            authorization_endpoint: text("authorization_endpoint"),
            token_endpoint: text("token_endpoint"),
            registration_endpoint: text("registration_endpoint"),
            server: server.clone(),
        }
    }

    /// Step 4: registers a client with one redirect address, and returns the
    /// answer.
    #[track_caller]
    pub fn register(wire: &Wire, discovered: &Discovered, name: &str, redirect: &str) -> Reply {
        wire.post_json(
            &discovered.registration_endpoint,
            &[],
            &json!({
                "client_name": name,
                "redirect_uris": [redirect],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            }),
        )
    }

    /// The address a connector sends the owner's browser to.
    pub fn authorize_address(
        discovered: &Discovered,
        client_id: &str,
        redirect: &str,
        challenge: &str,
        state: &str,
    ) -> String {
        format!(
            "{}?{}",
            discovered.authorization_endpoint,
            encoded(&[
                ("response_type", "code"),
                ("client_id", client_id),
                ("redirect_uri", redirect),
                ("code_challenge", challenge),
                ("code_challenge_method", "S256"),
                ("state", state),
                // Both clients send the resource on the authorization
                // request and on the token request.
                ("resource", &discovered.resource),
            ])
        )
    }

    /// Connects a chat with the name `name`, the whole way: discovery from
    /// the `401`, registration, the authorize page in the owner's browser,
    /// which signs in with a code from `code` when it is asked to and
    /// chooses Connect, PKCE, and the token.
    #[track_caller]
    pub fn connect(
        wire: &Wire,
        browser: &mut Browser,
        name: &str,
        code: impl FnOnce() -> String,
    ) -> Self {
        let discovered = Self::discover(wire);
        let registered = Self::register(wire, &discovered, name, CLAUDE_REDIRECT);
        assert_eq!(registered.status, 201, "{registered:?}");
        let client_id = registered.json()["client_id"]
            .as_str()
            .expect("a client id")
            .to_owned();

        let (verifier, challenge) = pkce();
        let state = b64_encode(&sodium::random_array::<16>());
        let address =
            Self::authorize_address(&discovered, &client_id, CLAUDE_REDIRECT, &challenge, &state);
        let page = browser.open_as_owner(&address, code);
        assert!(
            page.status == 200 && page.body.contains("value=\"connect\""),
            "not the Connect page: {page:?}"
        );
        let mut fields = page.hidden_fields();
        fields.push(("decision".to_owned(), "connect".to_owned()));
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let done = browser.submit("/oauth/authorize", &fields);
        let back = done
            .sends_on_to()
            .unwrap_or_else(|| panic!("the browser was not sent back: {done:?}"));
        assert!(back.starts_with(CLAUDE_REDIRECT), "{back}");
        assert_eq!(query_value(&back, "state").as_deref(), Some(state.as_str()));
        let code = query_value(&back, "code").expect("a code");

        let tokens = wire.post_form(
            &discovered.token_endpoint,
            &[],
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", CLAUDE_REDIRECT),
                ("client_id", &client_id),
                ("code_verifier", &verifier),
                ("resource", &discovered.resource),
            ],
        );
        assert_eq!(tokens.status, 200, "{tokens:?}");
        let tokens = tokens.json();
        assert_eq!(tokens["token_type"], "Bearer");
        assert_eq!(tokens["expires_in"], 3600);
        let mut connector = Self {
            wire: wire.clone(),
            endpoint: discovered.resource.clone(),
            discovered,
            client_id,
            redirect: CLAUDE_REDIRECT.to_owned(),
            access_token: tokens["access_token"].as_str().unwrap().to_owned(),
            refresh_token: tokens["refresh_token"].as_str().unwrap().to_owned(),
            next_id: 1,
        };
        connector.open_session();
        connector
    }

    /// Asks for new tokens with the refresh token it holds, and keeps them
    /// when it is given some. Returns the answer.
    #[track_caller]
    pub fn refresh(&mut self) -> Reply {
        let reply = self.wire.post_form(
            &self.discovered.token_endpoint,
            &[],
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &self.refresh_token),
                ("client_id", &self.client_id),
                ("resource", &self.discovered.resource),
            ],
        );
        if reply.status == 200 {
            let tokens = reply.json();
            self.access_token = tokens["access_token"].as_str().unwrap().to_owned();
            self.refresh_token = tokens["refresh_token"].as_str().unwrap().to_owned();
        }
        reply
    }

    /// Sends one JSON-RPC message to the endpoint with the token it holds.
    #[track_caller]
    pub fn post(&self, message: &Value) -> Reply {
        let bearer = format!("Bearer {}", self.access_token);
        self.wire.post_json(
            &self.endpoint,
            &[
                ("accept", "application/json, text/event-stream"),
                ("authorization", &bearer),
                ("mcp-protocol-version", "2025-11-25"),
            ],
            message,
        )
    }

    /// Sends a request and returns its result. Panics on anything but one
    /// JSON answer with a result.
    #[track_caller]
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let answer = self.try_request(method, params);
        answer
            .get("result")
            .cloned()
            .unwrap_or_else(|| panic!("{method} was answered with {answer}"))
    }

    /// Sends a request and returns the whole JSON-RPC answer.
    #[track_caller]
    pub fn try_request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() {
            message["params"] = params;
        }
        let reply = self.post(&message);
        assert!(
            reply
                .header("content-type")
                .is_some_and(|kind| kind.starts_with("application/json")),
            "{method}: {reply:?}"
        );
        // The server holds no stream open and sends nothing of its own.
        assert!(reply.header("mcp-session-id").is_none(), "{reply:?}");
        let answer = reply.json();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// Opens the MCP session: `initialize`, then the notice that it is
    /// done. Returns what the server said of itself.
    #[track_caller]
    pub fn open_session(&mut self) -> Value {
        let bearer = format!("Bearer {}", self.access_token);
        let reply = self.wire.post_json(
            &self.endpoint,
            &[
                ("accept", "application/json, text/event-stream"),
                ("authorization", &bearer),
            ],
            &initialize_request(1),
        );
        assert_eq!(reply.status, 200, "{reply:?}");
        let answer = reply.json();
        let result = answer["result"].clone();
        assert_eq!(result["protocolVersion"], "2025-11-25", "{answer}");
        let done = self.post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        assert_eq!(done.status, 202, "{done:?}");
        result
    }

    /// The tools the server lists.
    #[track_caller]
    pub fn tools(&mut self) -> Vec<Value> {
        self.request("tools/list", Value::Null)["tools"]
            .as_array()
            .cloned()
            .expect("a list of tools")
    }

    /// Calls a tool.
    #[track_caller]
    pub fn call(&mut self, tool: &str, arguments: Value) -> Called {
        let result = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        let content = result["content"].as_array().cloned().unwrap_or_default();
        assert_eq!(content.len(), 1, "a result is one text: {result}");
        assert_eq!(content[0]["type"], "text", "{result}");
        Called {
            text: content[0]["text"].as_str().unwrap_or_default().to_owned(),
            is_error: result["isError"] == true,
            structured: result.get("structuredContent").cloned(),
            meta: result.get("_meta").cloned(),
            result,
        }
    }
}

/// The `initialize` request of a chat's connector. It declares that it can
/// show a form, as a client that would let a model answer one might.
pub fn initialize_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": { "elicitation": { "form": {} } },
            "clientInfo": { "name": "scripted-chat", "version": "0.0.1" }
        }
    })
}
