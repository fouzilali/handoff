//! `/mcp`: the tools, over Streamable HTTP, for a chat with a valid token
//! (section 14; section 11, requirement 14).
//!
//! - A request without a valid token is answered `401` with
//!   `WWW-Authenticate: Bearer resource_metadata="<url>/.well-known/oauth-protected-resource"`,
//!   and reaches nothing else. A token is valid while it is an access token
//!   this device gave less than an hour ago, for a grant that still lives.
//! - Every request is answered by itself: the server keeps no MCP session
//!   and sends the client no request and no notification, so no form and no
//!   channel notice. Which chat calls is known from its token alone.
//! - The tools of a web device are answered by the server of [`crate::mcp`],
//!   as a session of the web device. `handoff_approve`, the card's tool, is
//!   answered by `card`.
//! - The card itself is the one resource, as on the stdio front (section 10,
//!   Cards): `resources/list` and `resources/read` give it to a chat with a
//!   valid token.
//!
//! # The library
//!
//! `rmcp` 3.11.0 serves a `ServerHandler` over Streamable HTTP as a `tower`
//! service. With `legacy_session_mode` off it makes a new handler for each
//! `POST`, gives it the one request, and answers with JSON when
//! `json_response` is on. It puts the request's `http::request::Parts` into
//! the request's extensions, and with them whatever a layer in front of it
//! put there: that is how the handler learns which chat calls.

use std::borrow::Cow;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State as Shared};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, DiscoverResult, ErrorCode, ListResourcesResult,
    ListToolsResult, PaginatedRequestParams, ProtocolVersion, ReadResourceRequestParams,
    ReadResourceResponse, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::mcp::card as the_card;
use crate::mcp::server::{self, Server};
use crate::mcp::tools::ToolName;
use crate::web::db::Caller;
use crate::web::{Reason, State, card};

/// The most bytes of a request to `/mcp`: what the library takes too.
const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;

/// The probe of the MCP revision after 2025-11-25.
const DISCOVER: &str = "server/discover";

/// The id of a request that is the newer revision's probe, `Some(Null)` when
/// the probe has none. `None` for anything else.
fn discover_probe(body: &[u8]) -> Option<Value> {
    let message: Value = serde_json::from_slice(body).ok()?;
    (message.get("method")? == DISCOVER).then(|| message.get("id").cloned().unwrap_or(Value::Null))
}

/// Section 10: "The server answers the newer revision's `server/discover`
/// probe as a method it does not have, so that a client falls back to
/// `initialize`." JSON-RPC error -32601.
///
/// The library would answer the probe itself, by the revision the probe
/// names, before the server is asked. So it is answered here.
fn no_such_method(id: Value) -> Response {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32601, "message": "Method not found" },
    });
    let mut response = (StatusCode::OK, body.to_string()).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.extensions_mut().insert(Reason("discover_probe"));
    response
}

fn answer(status: StatusCode, reason: &'static str) -> Response {
    let mut response = status.into_response();
    response.extensions_mut().insert(Reason(reason));
    response
}

/// The access token of a request: what follows `Bearer` in its
/// `Authorization` header.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then_some(token.trim())
        .filter(|token| !token.is_empty())
}

/// What a request without a valid token is answered (section 14, Connecting
/// a chat): `401`, and where the metadata of this resource is.
fn unauthorized(state: &State, reason: &'static str) -> Response {
    let challenge = format!(
        "Bearer resource_metadata=\"{}\"",
        state.config.url.at("/.well-known/oauth-protected-resource")
    );
    let mut response = StatusCode::UNAUTHORIZED.into_response();
    if let Ok(challenge) = HeaderValue::from_str(&challenge) {
        response.headers_mut().insert(WWW_AUTHENTICATE, challenge);
    }
    response.extensions_mut().insert(Reason(reason));
    response
}

/// Lets a request through to the tools only with a valid token, and notes
/// which chat it comes from (section 11, requirement 14: "A web device
/// answers a tool call only with a token it gave after the owner signed
/// in").
pub(crate) async fn require_token(
    Shared(state): Shared<Arc<State>>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(token) = bearer(request.headers()) else {
        return unauthorized(&state, "no_token");
    };
    match state.db.caller(token, state.now()).await {
        Ok(Some(caller)) => {
            request.extensions_mut().insert(caller);
        }
        Ok(None) => return unauthorized(&state, "bad_token"),
        Err(_) => return answer(StatusCode::INTERNAL_SERVER_ERROR, "web_db_failed"),
    }
    if request.method() != Method::POST {
        return next.run(request).await;
    }
    // The probe of the newer revision is answered here: see
    // [`no_such_method`]. Everything else goes on as it came.
    let (parts, body) = request.into_parts();
    let Ok(body) = axum::body::to_bytes(body, MAX_REQUEST_BYTES).await else {
        return answer(StatusCode::PAYLOAD_TOO_LARGE, "too_large");
    };
    if let Some(id) = discover_probe(&body) {
        return no_such_method(id);
    }
    next.run(Request::from_parts(parts, Body::from(body))).await
}

/// The service behind `/mcp`. `stopping` turns true when the front stops.
pub(crate) fn service(
    state: Arc<State>,
    mut stopping: watch::Receiver<bool>,
) -> StreamableHttpService<Tools, NeverSessionManager> {
    let config = StreamableHttpServerConfig::default()
        // No MCP session: every request is answered by itself, and the
        // server never has a request or a notice of its own to send.
        .with_legacy_session_mode(false)
        .with_json_response(true)
        // The library's check of the `Host` header is for a server anybody
        // on the machine's network can call. Here nothing is answered
        // without a token, and a proxy in front decides what `Host` says.
        .disable_allowed_hosts();
    let stop = config.cancellation_token.clone();
    tokio::spawn(async move {
        if stopping.wait_for(|stopping| *stopping).await.is_ok() {
            stop.cancel();
        }
    });
    StreamableHttpService::new(
        move || {
            Ok(Tools {
                state: state.clone(),
            })
        },
        Arc::new(NeverSessionManager::default()),
        config,
    )
}

/// The tools of the web device, for one request.
#[derive(Clone)]
pub(crate) struct Tools {
    state: Arc<State>,
}

/// The chat a request comes from, as [`require_token`] noted it.
fn caller_of(context: &RequestContext<RoleServer>) -> Option<Caller> {
    context
        .extensions
        .get::<Parts>()?
        .extensions
        .get::<Caller>()
        .cloned()
}

impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        server::chat_config()
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(server::revisions())
    }

    /// Section 10: the newer revision's probe is answered as a method the
    /// server does not have.
    async fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, McpError> {
        Err(McpError::new(
            ErrorCode::METHOD_NOT_FOUND,
            "Method not found",
            None,
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let mut tools: Vec<Tool> = ToolName::ON_THE_WEB
            .iter()
            .map(|tool| tool.tool())
            .collect();
        tools.push(card::tool());
        Ok(ListToolsResult::with_all_items(tools))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        if name == card::APPROVE_TOOL {
            return Some(card::tool());
        }
        ToolName::named_on_the_web(name).map(ToolName::tool)
    }

    /// Section 10, Cards: the one resource is the card, "on the stdio front
    /// and on the web device alike".
    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(the_card::list())
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        the_card::read(&request.uri).map(Into::into)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let state = &self.state;
        // Nothing gets here without a token: the layer in front sees to it.
        let Some(caller) = caller_of(&context) else {
            return Err(McpError::invalid_request(
                "this call came without a chat's token",
                None,
            ));
        };
        let card_tool = request.name == card::APPROVE_TOOL;
        let tool = ToolName::named_on_the_web(&request.name);
        if tool.is_none() && !card_tool {
            return Err(McpError::invalid_params("tool not found", None));
        }
        // Section 14, Sessions: the chat called a tool now.
        let link = state.chats.calling(state, &caller);
        let _ = state.db.called(&caller.client, state.now()).await;
        let arguments = request.arguments.unwrap_or_default();

        let answer = match tool {
            Some(tool) => {
                let server = Server::for_chat(link, state.url());
                let mut answer = server.call(tool, arguments, &context).await;
                // Section 14, "Approving where a chat sends": a message the
                // chat wants approved where it is sent was not sent. It is
                // kept here, unsent, until the owner has answered.
                if let Some(unsent) = server.take_unsent() {
                    state.sends.keep(&caller, unsent, state.now());
                }
                card::give_token(state, &caller, &mut answer).await;
                answer
            }
            None => card::approve(state, &caller, &link, arguments).await,
        };
        Ok(answer.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_probe_of_the_newer_revision_is_known_by_its_method() {
        let probe = br#"{"jsonrpc":"2.0","id":5,"method":"server/discover","params":{}}"#;
        assert_eq!(discover_probe(probe), Some(json!(5)));
        assert_eq!(
            discover_probe(br#"{"jsonrpc":"2.0","method":"server/discover"}"#),
            Some(Value::Null)
        );
        for other in [
            &br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#[..],
            br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"server/discover"}}"#,
            b"not json",
            b"",
            b"[]",
        ] {
            assert_eq!(discover_probe(other), None);
        }
    }

    #[test]
    fn the_token_is_what_follows_bearer() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            bearer(&headers).map(str::to_owned)
        };
        assert_eq!(with("Bearer hwa_abc").as_deref(), Some("hwa_abc"));
        assert_eq!(with("bearer hwa_abc").as_deref(), Some("hwa_abc"));
        assert_eq!(with("Bearer  hwa_abc ").as_deref(), Some("hwa_abc"));
        assert_eq!(with("Bearer"), None);
        assert_eq!(with("Bearer "), None);
        assert_eq!(with("Basic aGVsbG8="), None);
        assert_eq!(with("hwa_abc"), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }
}
