//! Connecting a chat (section 14).
//!
//! A chat connects as an OAuth 2.1 client, as Claude's and ChatGPT's
//! documentation of 1 December 2026 require of a connector:
//!
//! - the two metadata documents (RFC 9728 and RFC 8414);
//! - `POST /oauth/register` (RFC 7591), which takes only redirect addresses
//!   on the list;
//! - `GET /oauth/authorize`, which asks the owner to sign in and then to
//!   connect or cancel, and gives a code that works once, for 60 seconds,
//!   and only with PKCE's `S256`;
//! - `POST /oauth/token`, which gives an access token good for 1 hour and a
//!   refresh token good for 30 days that is replaced at every use.
//!
//! Clients are public: the only client authentication is `none`. Client id
//! metadata documents are not supported, so the device fetches nothing a
//! stranger names.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Form;
use axum::body::Bytes;
use axum::extract::rejection::FormRejection;
use axum::extract::{OriginalUri, Query, State as Shared};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use handoff_core::header::is_direction_control;

use crate::cli::plain;
use crate::daemon::sessions::{MAX_CLIENT_CHARS, clean};
use crate::web::config::redirect_host;
use crate::web::db::{ACCESS_SECONDS, Client, NewTokens};
use crate::web::owner::{self, Visitor};
use crate::web::secrets::{self, Kept};
use crate::web::{Reason, State, pages};

/// The most redirect addresses one client may register.
const MAX_REDIRECTS: usize = 8;

/// A JSON answer with a reason code for the log.
fn json_answer(status: StatusCode, reason: &'static str, body: &Value) -> Response {
    let mut response = (status, body.to_string()).into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.extensions_mut().insert(Reason(reason));
    response
}

/// An OAuth error answer (RFC 6749, section 5.2; RFC 7591, section 3.2.2).
fn oauth_error(
    status: StatusCode,
    reason: &'static str,
    error: &str,
    description: &str,
) -> Response {
    json_answer(
        status,
        reason,
        &json!({ "error": error, "error_description": description }),
    )
}

/// `GET /.well-known/oauth-protected-resource` (RFC 9728): `<url>/mcp` is
/// the resource, and `<url>` its one authorization server.
pub(crate) async fn resource_metadata(Shared(state): Shared<Arc<State>>) -> Response {
    json_answer(
        StatusCode::OK,
        "ok",
        &json!({
            "resource": state.config.url.mcp(),
            "authorization_servers": [state.config.url.as_str()],
        }),
    )
}

/// `GET /.well-known/oauth-authorization-server` (RFC 8414): the endpoints,
/// `S256` as the only code challenge method, `none` as the only client
/// authentication, and the grant types `authorization_code` and
/// `refresh_token`.
pub(crate) async fn server_metadata(Shared(state): Shared<Arc<State>>) -> Response {
    let url = &state.config.url;
    json_answer(
        StatusCode::OK,
        "ok",
        &json!({
            "issuer": url.as_str(),
            "authorization_endpoint": url.at("/oauth/authorize"),
            "token_endpoint": url.at("/oauth/token"),
            "registration_endpoint": url.at("/oauth/register"),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
        }),
    )
}

/// `POST /oauth/register` (RFC 7591).
///
/// A redirect address is accepted only when it is on the list (section 11,
/// requirement 14). Whatever else the client asks for, it is registered as
/// a public client for the authorization code flow, and the answer says so,
/// as RFC 7591 lets a server do.
pub(crate) async fn register(Shared(state): Shared<Arc<State>>, body: Bytes) -> Response {
    let bad = |reason, description: &str| {
        oauth_error(
            StatusCode::BAD_REQUEST,
            reason,
            "invalid_client_metadata",
            description,
        )
    };
    let Ok(Value::Object(asked)) = serde_json::from_slice::<Value>(&body) else {
        return bad("bad_registration", "the body must be a JSON object");
    };
    let Some(listed) = asked.get("redirect_uris").and_then(Value::as_array) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "no_redirect",
            "invalid_redirect_uri",
            "redirect_uris must be a list of redirect addresses",
        );
    };
    let redirects: Option<Vec<String>> = listed
        .iter()
        .map(|address| address.as_str().map(str::to_owned))
        .collect();
    let redirects = redirects.unwrap_or_default();
    let all_on_the_list = !redirects.is_empty()
        && redirects.len() <= MAX_REDIRECTS
        && redirects
            .iter()
            .all(|address| state.config.accepts_redirect(address));
    if !all_on_the_list {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "redirect_not_on_the_list",
            "invalid_redirect_uri",
            "a redirect address is not one this web device accepts",
        );
    }
    // The name is what the owner is shown, and what the chat's session is
    // labelled with (section 14, Sessions).
    let name = asked
        .get("client_name")
        .and_then(Value::as_str)
        .map(registered_name)
        .unwrap_or_default();
    if name.is_empty() {
        return bad("no_client_name", "client_name is needed");
    }

    let now = state.now();
    let Ok(id) = state.db.register_client(&name, &redirects, now).await else {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "web_db_failed",
            "server_error",
            "the registration could not be kept",
        );
    };
    json_answer(
        StatusCode::CREATED,
        "registered",
        &json!({
            "client_id": id,
            "client_id_issued_at": now,
            "client_name": name,
            "redirect_uris": redirects,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        }),
    )
}

/// The name a client is registered under, from the name it gave.
///
/// It is cleaned as the client name of a session is (section 8): no control
/// character, and at most 64 characters. It is also what the chat's label
/// ends with, and a label is what a sender names as `session` and what a
/// message carries in `from_session` (section 14, Sessions; section 7,
/// Targets). So it holds nothing a header line may not hold, which is a
/// direction control or a line separator (section 5), and it is written as
/// `handoff status` shows a label: runs of white space as one space, and
/// none at either end. Then the label a person reads there is the label,
/// character for character.
fn registered_name(given: &str) -> String {
    let kept: String = given
        .chars()
        .filter(|ch| !is_direction_control(*ch))
        .collect();
    let shown = plain(&clean(&kept, usize::MAX));
    let cut: String = shown.chars().take(MAX_CLIENT_CHARS).collect();
    cut.trim_end().to_owned()
}

/// A request to connect that passed its checks.
struct Asked {
    client: Client,
    redirect: String,
    challenge: String,
    state: Option<String>,
}

/// Why a request to connect is not put to the owner.
enum NotAsked {
    /// The client or its redirect address is not known. Nothing is sent to
    /// any address: the owner is shown a page.
    Page(&'static str, &'static str),
    /// Anything else. The client is told, at its redirect address.
    Back {
        reason: &'static str,
        redirect: String,
        error: &'static str,
        description: &'static str,
        state: Option<String>,
    },
}

/// The parameters of a request to connect that the Connect form sends back.
const CARRIED: [&str; 7] = [
    "response_type",
    "client_id",
    "redirect_uri",
    "code_challenge",
    "code_challenge_method",
    "state",
    "resource",
];

/// Checks a request to connect (section 14, Connecting a chat).
async fn read_request(state: &State, params: &HashMap<String, String>) -> Result<Asked, NotAsked> {
    let param = |name: &str| params.get(name).map(String::as_str).unwrap_or("");
    let client = match state.db.client(param("client_id")).await {
        Ok(Some(client)) => client,
        Ok(None) => {
            return Err(NotAsked::Page(
                "unknown_client",
                "This chat is not registered with this web device, or its registration is too \
                 old.",
            ));
        }
        Err(_) => return Err(NotAsked::Page("web_db_failed", "The web device failed.")),
    };
    // Section 11, requirement 14: the address must be one the client
    // registered, and still one on the list.
    let redirect = param("redirect_uri");
    let registered = client.redirects.iter().any(|address| address == redirect);
    if !registered || !state.config.accepts_redirect(redirect) {
        return Err(NotAsked::Page(
            "redirect_not_on_the_list",
            "The address this chat asks to be sent back to is not one it registered, or not one \
             this web device accepts.",
        ));
    }
    let given_state = params.get("state").cloned();
    let back = |reason, error, description| NotAsked::Back {
        reason,
        redirect: redirect.to_owned(),
        error,
        description,
        state: given_state.clone(),
    };
    if param("response_type") != "code" {
        return Err(back(
            "bad_response_type",
            "unsupported_response_type",
            "response_type must be code",
        ));
    }
    // Section 14: "PKCE with `S256` is required."
    let challenge = param("code_challenge");
    if param("code_challenge_method") != "S256" || !secrets::is_pkce_challenge(challenge) {
        return Err(back(
            "no_pkce",
            "invalid_request",
            "a code_challenge with code_challenge_method=S256 is required",
        ));
    }
    // Section 14: "The `resource` parameter, when sent, must be `<url>/mcp`."
    if params.contains_key("resource") && param("resource") != state.config.url.mcp() {
        return Err(back(
            "wrong_resource",
            "invalid_target",
            "resource must be the MCP endpoint of this web device",
        ));
    }
    Ok(Asked {
        client,
        redirect: redirect.to_owned(),
        challenge: challenge.to_owned(),
        state: given_state,
    })
}

/// What the token of the Connect form is for: this client, this redirect
/// address and this challenge.
fn connect_form(asked: &Asked) -> String {
    format!(
        "connect\n{}\n{}\n{}",
        asked.client.id, asked.redirect, asked.challenge
    )
}

/// The client's redirect address with the answer in its query.
fn answer_address(redirect: &str, answer: &[(&str, &str)], state: Option<&str>) -> Option<String> {
    let mut address = reqwest::Url::parse(redirect).ok()?;
    {
        let mut query = address.query_pairs_mut();
        for (name, value) in answer {
            query.append_pair(name, value);
        }
        if let Some(state) = state {
            query.append_pair("state", state);
        }
    }
    Some(address.into())
}

/// Sends the browser back to the client with an answer.
fn back(
    reason: &'static str,
    redirect: &str,
    answer: &[(&str, &str)],
    state: Option<&str>,
) -> Response {
    match answer_address(redirect, answer, state) {
        Some(address) => pages::back_to_client(reason, &address, &redirect_host(redirect)),
        None => pages::cannot_connect(reason, "The address to go back to cannot be read."),
    }
}

fn not_asked(refusal: NotAsked) -> Response {
    match refusal {
        NotAsked::Page(reason, why) => pages::cannot_connect(reason, why),
        NotAsked::Back {
            reason,
            redirect,
            error,
            description,
            state,
        } => back(
            reason,
            &redirect,
            &[("error", error), ("error_description", description)],
            state.as_deref(),
        ),
    }
}

/// `GET /oauth/authorize`: asks the owner to sign in, then shows the
/// client's name and the host of its redirect address and asks whether to
/// connect.
pub(crate) async fn authorize(
    Shared(state): Shared<Arc<State>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let asked = match read_request(&state, &params).await {
        Ok(asked) => asked,
        Err(refusal) => return not_asked(refusal),
    };
    let Ok(visitor) = owner::visitor(&state, &headers).await else {
        return pages::failed("web_db_failed");
    };
    if !visitor.owner {
        let next = uri.path_and_query().map_or("", |next| next.as_str());
        return owner::ask_for_the_code(&visitor, next, false);
    }
    let Visitor {
        cookie: Some(cookie),
        ..
    } = visitor
    else {
        return pages::failed("no_cookie");
    };
    let token = secrets::form_token(&cookie, &connect_form(&asked));
    let fields: Vec<(&str, &str)> = CARRIED
        .iter()
        .filter_map(|name| params.get(*name).map(|value| (*name, value.as_str())))
        .collect();
    let page = pages::connect(
        &asked.client.name,
        &redirect_host(&asked.redirect),
        &state.address.to_string(),
        &token,
        &fields,
    );
    pages::with_cookie(page, &owner::keep_session(&cookie))
}

/// `POST /oauth/authorize`: Connect or Cancel. Only the owner's session
/// with the form's token connects a chat.
pub(crate) async fn decide(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        return pages::bad_form();
    };
    let Ok(visitor) = owner::visitor(&state, &headers).await else {
        return pages::failed("web_db_failed");
    };
    let Visitor {
        cookie: Some(cookie),
        owner: true,
    } = visitor
    else {
        return pages::refused("no_session");
    };
    let asked = match read_request(&state, &form).await {
        Ok(asked) => asked,
        Err(refusal) => return not_asked(refusal),
    };
    let token = form.get("token").map_or("", String::as_str);
    if !secrets::form_token_holds(&cookie, &connect_form(&asked), token) {
        return pages::refused("no_form_token");
    }
    match form.get("decision").map(String::as_str) {
        Some("connect") => {}
        Some("cancel") => {
            return back(
                "connect_cancelled",
                &asked.redirect,
                &[
                    ("error", "access_denied"),
                    ("error_description", "the owner chose Cancel"),
                ],
                asked.state.as_deref(),
            );
        }
        _ => return pages::refused("no_decision"),
    }

    // The code works once, for 60 seconds.
    let code = secrets::random_with(secrets::CODE_PREFIX);
    let kept = state
        .db
        .add_code(
            &Kept::of(&code),
            &asked.client.id,
            &asked.redirect,
            &asked.challenge,
            state.now(),
        )
        .await;
    if kept.is_err() {
        return pages::failed("web_db_failed");
    }
    back(
        "connect_approved",
        &asked.redirect,
        &[("code", &code)],
        asked.state.as_deref(),
    )
}

/// `POST /oauth/token`: a code, or a refresh token, for new tokens.
pub(crate) async fn token(
    Shared(state): Shared<Arc<State>>,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    let bad_request = |reason, error, description| {
        oauth_error(StatusCode::BAD_REQUEST, reason, error, description)
    };
    let Ok(Form(form)) = form else {
        return bad_request(
            "bad_token_request",
            "invalid_request",
            "the body must be application/x-www-form-urlencoded",
        );
    };
    let field = |name: &str| form.get(name).map(String::as_str).unwrap_or("");
    // Section 14: "The `resource` parameter, when sent, must be `<url>/mcp`."
    if form.contains_key("resource") && field("resource") != state.config.url.mcp() {
        return bad_request(
            "wrong_resource",
            "invalid_target",
            "resource must be the MCP endpoint of this web device",
        );
    }
    let client = field("client_id");
    if client.is_empty() {
        return bad_request("no_client", "invalid_request", "client_id is needed");
    }

    let access = secrets::random_with(secrets::ACCESS_PREFIX);
    let refresh = secrets::random_with(secrets::REFRESH_PREFIX);
    let new = NewTokens {
        access: Kept::of(&access),
        refresh: Kept::of(&refresh),
    };
    let now = state.now();
    let outcome = match field("grant_type") {
        "authorization_code" => {
            state
                .db
                .exchange_code(
                    field("code"),
                    client,
                    field("redirect_uri"),
                    field("code_verifier"),
                    &new,
                    now,
                )
                .await
        }
        "refresh_token" => {
            state
                .db
                .refresh(field("refresh_token"), client, &new, now)
                .await
        }
        _ => {
            return bad_request(
                "bad_grant_type",
                "unsupported_grant_type",
                "grant_type must be authorization_code or refresh_token",
            );
        }
    };
    match outcome {
        Ok(Ok(())) => json_answer(
            StatusCode::OK,
            "tokens_given",
            &json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": ACCESS_SECONDS,
                "refresh_token": refresh,
            }),
        ),
        // Claude's documentation: "Return RFC 6749-compliant error codes
        // when a refresh token is no longer valid: `invalid_grant`".
        Ok(Err(refused)) => bad_request(
            refused.code(),
            "invalid_grant",
            "the code or the refresh token is not good: it is unknown, used, too old, or not \
             this client's",
        ),
        Err(_) => oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "web_db_failed",
            "server_error",
            "the tokens could not be kept",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 14, Sessions: the label of a chat is the device's name, `/`,
    /// and the client's name as it registered. What is registered can be
    /// named as `session` exactly as `handoff status` shows it, and can
    /// stand in `from_session`.
    #[test]
    fn a_registered_name_is_one_that_a_label_can_end_with() {
        for (given, registered) in [
            ("Claude", "Claude"),
            ("  Claude  ", "Claude"),
            ("My \t  Chat\n", "My Chat"),
            ("Cha\u{1b}t", "Chat"),
            ("Chat\u{202e}GPT\u{2066}", "ChatGPT"),
            ("two\u{2028}lines", "twolines"),
            ("\u{7}\u{1b}", ""),
            ("   ", ""),
        ] {
            let name = registered_name(given);
            assert_eq!(name, registered, "{given:?}");
            assert_eq!(plain(&name), name, "status shows it as it is");
        }
        let long = registered_name(&format!("{} tail", "x".repeat(63)));
        assert_eq!(long, "x".repeat(63));
        assert_eq!(registered_name(&"y".repeat(100)).chars().count(), 64);
    }

    #[test]
    fn the_answer_goes_into_the_query_of_the_redirect_address() {
        assert_eq!(
            answer_address(
                "https://claude.ai/api/mcp/auth_callback",
                &[("code", "hwc_a-b_c")],
                Some("s t&a=te")
            )
            .unwrap(),
            "https://claude.ai/api/mcp/auth_callback?code=hwc_a-b_c&state=s+t%26a%3Dte"
        );
        // What the address already asks for stays.
        assert_eq!(
            answer_address(
                "https://two.example/a?b=c",
                &[("error", "access_denied")],
                None
            )
            .unwrap(),
            "https://two.example/a?b=c&error=access_denied"
        );
        assert_eq!(answer_address("not an address", &[], None), None);
    }
}
