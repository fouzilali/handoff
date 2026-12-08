//! Signing in as the owner (section 14).
//!
//! Two things need the owner: connecting a chat, and approving a message on
//! the device's page. The owner proves it with a one-time code that only
//! someone at the web device's machine can get, from `handoff web code`.
//!
//! - A page that needs the owner asks for the code. A right code gives the
//!   browser a session cookie, `Secure`, `HttpOnly` and `SameSite=Lax`, good
//!   for 30 days from its last use. `web.db` keeps its SHA-256.
//! - Every form carries a token bound to the browser's cookie, and a `POST`
//!   without it is refused. The form that asks for the code has one too: a
//!   browser that has no cookie yet is given one that is no session of the
//!   owner, and that only binds the form to the browser that was shown it.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Form;
use axum::extract::State as Shared;
use axum::extract::rejection::FormRejection;
use axum::http::header::{COOKIE, LOCATION};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use handoff_core::ids::MessageId;

use crate::web::db::{BROWSER_SECONDS, DbError};
use crate::web::secrets::{self, Kept};
use crate::web::{Reason, State, pages};

/// The name of the cookie.
pub(crate) const COOKIE_NAME: &str = "handoff_web";

/// What the token of the form that asks for the code is for.
const SIGN_IN_FORM: &str = "signin";

/// Who sent a request, as far as its cookie says.
pub(crate) struct Visitor {
    /// The cookie the browser sent, when it has the form of one of ours.
    pub(crate) cookie: Option<String>,
    /// True when that cookie is a session of the owner.
    pub(crate) owner: bool,
}

/// The value of our cookie in the request's headers, when it has the form
/// of one this device gives.
fn cookie_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value.to_owned())
        .filter(|value| secrets::is_random_secret(value))
}

/// Reads who sent a request. A session of the owner counts as used now.
pub(crate) async fn visitor(state: &State, headers: &HeaderMap) -> Result<Visitor, DbError> {
    let cookie = cookie_of(headers);
    let owner = match &cookie {
        Some(cookie) => state.db.browser(&Kept::of(cookie), state.now()).await?,
        None => false,
    };
    Ok(Visitor { cookie, owner })
}

/// The `Set-Cookie` line for a cookie: `Secure`, `HttpOnly` and
/// `SameSite=Lax` (section 14). `seconds` is how long the browser keeps it,
/// or `None` for as long as the browser is open.
fn set_cookie(value: &str, seconds: Option<i64>) -> String {
    let kept = seconds.map_or_else(String::new, |seconds| format!("; Max-Age={seconds}"));
    format!("{COOKIE_NAME}={value}; Path=/{kept}; Secure; HttpOnly; SameSite=Lax")
}

/// The `Set-Cookie` line that keeps the owner's session for 30 days more.
pub(crate) fn keep_session(cookie: &str) -> String {
    set_cookie(cookie, Some(BROWSER_SECONDS))
}

/// The page that asks for the code, for a visitor who is not the owner.
/// `next` is the page the visitor asked for.
pub(crate) fn ask_for_the_code(visitor: &Visitor, next: &str, wrong: bool) -> Response {
    // The form is bound to this browser: to the cookie it has, or to one
    // it is given with the page.
    let (cookie, new) = match &visitor.cookie {
        Some(cookie) => (cookie.clone(), false),
        None => (secrets::random_secret(), true),
    };
    let token = secrets::form_token(&cookie, SIGN_IN_FORM);
    let page = pages::sign_in(next, &token, wrong);
    if new {
        pages::with_cookie(page, &set_cookie(&cookie, None))
    } else {
        page
    }
}

/// True for a place the sign-in may send the owner on to: the approval page
/// of a message, the page of a message a chat wants to send, or a request to
/// connect a chat. Nothing else, and never another site.
fn is_owner_page(next: &str) -> bool {
    if next.len() > 4096 || next.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return false;
    }
    if let Some(id) = next
        .strip_prefix("/approve/")
        .or_else(|| next.strip_prefix("/send/"))
    {
        return MessageId::parse(id).is_ok();
    }
    next.starts_with("/oauth/authorize?")
}

/// `POST /signin`: the one-time code.
pub(crate) async fn sign_in(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
    form: Result<Form<HashMap<String, String>>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        return pages::bad_form();
    };
    let field = |name: &str| form.get(name).map_or("", String::as_str);
    let next = Some(field("next")).filter(|next| is_owner_page(next));
    // A form of this device, shown to this browser.
    let Some(cookie) = cookie_of(&headers) else {
        return pages::refused("no_session");
    };
    if !secrets::form_token_holds(&cookie, SIGN_IN_FORM, field("token")) {
        return pages::refused("no_form_token");
    }

    let entered = field("code").trim();
    // Only text with the form of a code is tried, and only such a try is
    // counted against the code.
    let right = if secrets::is_owner_code(entered) {
        match state.db.try_owner_code(entered, state.now()).await {
            Ok(right) => right,
            Err(_) => return pages::failed("web_db_failed"),
        }
    } else {
        false
    };
    if !right {
        let visitor = Visitor {
            cookie: Some(cookie),
            owner: false,
        };
        return ask_for_the_code(&visitor, next.unwrap_or(""), true);
    }

    // A session of its own: not the cookie the form was bound to.
    let session = secrets::random_secret();
    if state
        .db
        .add_browser(&Kept::of(&session), state.now())
        .await
        .is_err()
    {
        return pages::failed("web_db_failed");
    }
    let answer = match next {
        Some(next) => {
            let mut answer = StatusCode::SEE_OTHER.into_response();
            if let Ok(to) = HeaderValue::from_str(next) {
                answer.headers_mut().insert(LOCATION, to);
            }
            answer.extensions_mut().insert(Reason("signed_in"));
            answer
        }
        None => pages::signed_in(),
    };
    pages::with_cookie(answer, &keep_session(&session))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 14: the cookie is "`Secure`, `HttpOnly` and `SameSite=Lax`,
    /// good for 30 days from its last use".
    #[test]
    fn the_cookie_is_secure_http_only_and_same_site_lax() {
        assert_eq!(
            keep_session("VALUE"),
            "handoff_web=VALUE; Path=/; Max-Age=2592000; Secure; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            set_cookie("VALUE", None),
            "handoff_web=VALUE; Path=/; Secure; HttpOnly; SameSite=Lax"
        );
    }

    #[test]
    fn only_a_cookie_of_ours_with_the_form_of_one_is_read() {
        let value = secrets::random_secret();
        let with = |line: String| {
            let mut headers = HeaderMap::new();
            headers.insert(COOKIE, HeaderValue::from_str(&line).unwrap());
            cookie_of(&headers)
        };
        assert_eq!(with(format!("handoff_web={value}")), Some(value.clone()));
        assert_eq!(
            with(format!("other=1; handoff_web={value}; more=2")),
            Some(value.clone())
        );
        assert_eq!(with(format!("handoff_web2={value}")), None);
        assert_eq!(with("handoff_web=short".to_owned()), None);
        assert_eq!(with(format!("handoff_web={value}x")), None);
        assert_eq!(cookie_of(&HeaderMap::new()), None);
    }

    #[test]
    fn a_sign_in_leads_on_only_to_a_page_of_this_device_that_needs_the_owner() {
        for good in [
            "/approve/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "/send/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "/oauth/authorize?client_id=wcl_x&state=a%20b",
        ] {
            assert!(is_owner_page(good), "{good}");
        }
        for bad in [
            "",
            "/",
            "//evil.example/approve/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "https://evil.example/",
            "/approve/",
            "/approve/../oauth/token",
            "/approve/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/x",
            "/send/",
            "/send/../approve/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "/send/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/x",
            "/sent/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            "/oauth/authorize",
            "/oauth/token?x=1",
            "/oauth/authorize?x=1\r\nSet-Cookie: a=b",
            "/oauth/authorize?x=a b",
            "\\\\evil.example",
        ] {
            assert!(!is_owner_page(bad), "{bad}");
        }
    }
}
