//! The pages of the web device, as HTML (section 14).
//!
//! There are few, and each is one small document: a style inside it, no
//! script, no image and no address of another site, which is all that the
//! `Content-Security-Policy` of section 14 lets a page have. Every text that
//! did not come from this program, such as a client's name or a subject, is
//! written through [`escape`], so it can add no element.

use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, HeaderValue, SET_COOKIE};
use axum::response::{IntoResponse, Response};

use crate::web::Reason;

/// The style of every page.
const STYLE: &str = "body { font-family: system-ui, sans-serif; max-width: 34rem; margin: 4rem \
auto; padding: 0 1rem; line-height: 1.5; } code, pre { background: #f2f2f2; padding: 0.15rem \
0.35rem; border-radius: 0.25rem; } pre { padding: 1rem; white-space: pre-wrap; overflow-wrap: \
anywhere; } input, button { font: inherit; padding: 0.4rem 0.8rem; margin: 0.25rem 0.5rem \
0.25rem 0; } .quiet { color: #555; }";

/// Text made safe to stand in HTML, as content and inside a quoted
/// attribute.
pub(crate) fn escape(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => safe.push_str("&amp;"),
            '<' => safe.push_str("&lt;"),
            '>' => safe.push_str("&gt;"),
            '"' => safe.push_str("&quot;"),
            '\'' => safe.push_str("&#39;"),
            _ => safe.push(ch),
        }
    }
    safe
}

/// A whole document. `head` is more for the head, and `body` the content,
/// both HTML already.
fn document(title: &str, head: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta \
         name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta \
         name=\"referrer\" content=\"no-referrer\">\n{head}<title>{}</title>\n<style>{STYLE}</style>\n\
         </head>\n<body>\n<h1>{}</h1>\n{body}</body>\n</html>\n",
        escape(title),
        escape(title),
    )
}

/// A page as an answer.
pub(crate) fn page(status: StatusCode, reason: &'static str, title: &str, body: &str) -> Response {
    page_with_head(status, reason, title, "", body)
}

fn page_with_head(
    status: StatusCode,
    reason: &'static str,
    title: &str,
    head: &str,
    body: &str,
) -> Response {
    let mut response = (status, document(title, head, body)).into_response();
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response.extensions_mut().insert(Reason(reason));
    response
}

/// Adds a cookie to an answer.
pub(crate) fn with_cookie(mut response: Response, cookie: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

/// What is answered where there is nothing.
pub(crate) fn nothing_here() -> Response {
    page(
        StatusCode::NOT_FOUND,
        "not_found",
        "Nothing here",
        "<p>This is a handoff.md web device. There is no page at this address.</p>\n",
    )
}

/// What is answered when this program failed.
pub(crate) fn failed(reason: &'static str) -> Response {
    page(
        StatusCode::INTERNAL_SERVER_ERROR,
        reason,
        "Something went wrong",
        "<p>The web device could not answer. Nothing was changed. Try again.</p>\n",
    )
}

/// What is answered when a POST form body cannot be read as form fields.
pub(crate) fn bad_form() -> Response {
    page(
        StatusCode::BAD_REQUEST,
        "bad_form",
        "Bad request",
        "<p>This request was not valid. Nothing was changed.</p>\n",
    )
}

/// What is answered to a form that came without what a form of this device
/// carries: the owner's session, or the form's token (section 14).
pub(crate) fn refused(reason: &'static str) -> Response {
    page(
        StatusCode::FORBIDDEN,
        reason,
        "Not done",
        "<p>This request did not come from a page of this web device that you were signed in \
         on. Nothing was changed. Open the page again and use its buttons.</p>\n",
    )
}

/// The page that asks for the owner's one-time code (section 14, "Signing
/// in as the owner"). `next` is where the owner wanted to go, and `token`
/// the form's token.
pub(crate) fn sign_in(next: &str, token: &str, wrong: bool) -> Response {
    let said = if wrong {
        "<p><strong>That code is not right, or it is no longer good.</strong> A code works once, \
         for 10 minutes, and five wrong tries cancel it.</p>\n"
    } else {
        ""
    };
    let body = format!(
        "{said}<p>This page is for the owner of this handoff.md web device. Run <code>handoff \
         web code</code> in a terminal on the machine that runs the device, and enter the code \
         it prints.</p>\n<form method=\"post\" action=\"/signin\">\n<input type=\"hidden\" \
         name=\"token\" value=\"{}\">\n<input type=\"hidden\" name=\"next\" value=\"{}\">\n<label>Code \
         <input name=\"code\" autocomplete=\"off\" autocapitalize=\"off\" spellcheck=\"false\" \
         maxlength=\"64\" required autofocus></label>\n<button type=\"submit\">Sign \
         in</button>\n</form>\n",
        escape(token),
        escape(next),
    );
    let (status, reason) = if wrong {
        (StatusCode::FORBIDDEN, "wrong_code")
    } else {
        (StatusCode::OK, "sign_in")
    };
    page(status, reason, "Sign in to your web device", &body)
}

/// The page shown after a sign-in that had nowhere to go on to.
pub(crate) fn signed_in() -> Response {
    page(
        StatusCode::OK,
        "signed_in",
        "Signed in",
        "<p>You are signed in on this browser. You can close this page.</p>\n",
    )
}

/// What the Connect page asks (section 14, Connecting a chat).
pub(crate) fn connect_question(address: &str) -> String {
    format!("Connect this chat to handoff as {address}? ")
}

/// The page that asks whether to connect a chat (section 14): the client's
/// name, the host of its redirect address, the question, and Connect and
/// Cancel. `fields` are the request's parameters, sent back with the form.
pub(crate) fn connect(
    client_name: &str,
    redirect_host: &str,
    address: &str,
    token: &str,
    fields: &[(&str, &str)],
) -> Response {
    let mut hidden = format!(
        "<input type=\"hidden\" name=\"token\" value=\"{}\">\n",
        escape(token)
    );
    for (name, value) in fields {
        hidden.push_str(&format!(
            "<input type=\"hidden\" name=\"{}\" value=\"{}\">\n",
            escape(name),
            escape(value)
        ));
    }
    let body = format!(
        "<p>A chat asks to use your handoff.md web device.</p>\n<p>Its name, as it gave it: \
         <strong>{}</strong><br>\nIt will be sent back to: <strong>{}</strong></p>\n<p \
         class=\"quiet\">Anybody can give any name. Connect only a chat you were setting up \
         just now.</p>\n<p><strong>{}</strong></p>\n<form method=\"post\" \
         action=\"/oauth/authorize\">\n{hidden}<button type=\"submit\" name=\"decision\" \
         value=\"connect\">Connect</button>\n<button type=\"submit\" name=\"decision\" \
         value=\"cancel\">Cancel</button>\n</form>\n",
        escape(client_name),
        escape(redirect_host),
        escape(&connect_question(address)),
    );
    page(StatusCode::OK, "connect", "Connect a chat", &body)
}

/// The page that sends the browser back to the client, to `address`, which
/// is the client's redirect address with the answer in its query.
///
/// It is a page and not a redirect. The browser comes here from a form of
/// this device, and section 14 gives every page `form-action 'self'`: a
/// browser that holds a redirect after a form to that rule, as Chrome does,
/// would not follow one to the client's site. A page that sends the browser
/// on is no answer to a form.
pub(crate) fn back_to_client(reason: &'static str, address: &str, host: &str) -> Response {
    let head = format!(
        "<meta http-equiv=\"refresh\" content=\"0;url={}\">\n",
        escape(address)
    );
    let body = format!(
        "<p>You are being sent back to {}.</p>\n<p><a href=\"{}\">Continue</a></p>\n",
        escape(host),
        escape(address)
    );
    page_with_head(StatusCode::OK, reason, "Back to your chat", &head, &body)
}

/// A request to connect that cannot be answered to the client, because the
/// client or its redirect address is not known (section 11, requirement
/// 14).
pub(crate) fn cannot_connect(reason: &'static str, why: &str) -> Response {
    let body = format!(
        "<p>{}</p>\n<p>Nothing was connected. Start again from your chat.</p>\n",
        escape(why)
    );
    page(
        StatusCode::BAD_REQUEST,
        reason,
        "This chat cannot be connected",
        &body,
    )
}

/// The approval page of a message (section 14, "Approving on the web"): the
/// two lines of section 10, Accept gate, and Accept and Decline as buttons
/// of a form. `question` is those two lines, the subject last.
pub(crate) fn approve(id: &str, question: &str, token: &str) -> Response {
    let body = format!(
        "<pre>{}</pre>\n<form method=\"post\" action=\"/approve/{}\">\n<input type=\"hidden\" \
         name=\"token\" value=\"{}\">\n<button type=\"submit\" name=\"decision\" \
         value=\"accept\">Accept</button>\n<button type=\"submit\" name=\"decision\" \
         value=\"decline\">Decline</button>\n</form>\n<p class=\"quiet\">The subject was \
         written by the sender. Accepting gives the message to your chats on this web \
         device.</p>\n",
        escape(question),
        escape(id),
        escape(token),
    );
    page(
        StatusCode::OK,
        "approval_asked",
        "Accept this handoff?",
        &body,
    )
}

/// Section 14: "A page ... for a message that does not wait, that is not
/// for this device, or that does not exist says only that there is nothing
/// to approve."
pub(crate) fn nothing_to_approve() -> Response {
    page(
        StatusCode::NOT_FOUND,
        "nothing_to_approve",
        "Nothing to approve",
        "<p>There is nothing to approve here.</p>\n",
    )
}

/// The page after Accept. It names the message and its sender, and nothing
/// else of it.
pub(crate) fn accepted(id: &str, from: &str) -> Response {
    let body = format!(
        "<p>Accepted <code>{}</code> from {}.</p>\n<p>Go back to your chat and ask it to read \
         the message.</p>\n",
        escape(id),
        escape(from)
    );
    page(StatusCode::OK, "accepted", "Accepted", &body)
}

/// The page after Decline.
pub(crate) fn declined() -> Response {
    page(
        StatusCode::OK,
        "declined",
        "Not accepted",
        "<p>Not accepted. The message stays waiting.</p>\n",
    )
}

/// The page after an Accept that the device could not carry out. `why` is
/// the daemon's own text, which holds nothing of the message.
pub(crate) fn not_accepted(why: &str) -> Response {
    let body = format!(
        "<p>Not accepted: {}</p>\n<p>Nothing of the message was given to a chat.</p>\n",
        escape(why)
    );
    page(StatusCode::CONFLICT, "not_accepted", "Not accepted", &body)
}

/// The page on which the owner approves a message a chat wants to send
/// (section 14, "Approving where a chat sends"): the two lines of section 7,
/// "Approved where it was sent", and Accept and Decline as buttons of a
/// form. `question` is those two lines, the subject last.
pub(crate) fn approve_send(id: &str, question: &str, token: &str) -> Response {
    let body = format!(
        "<pre>{}</pre>\n<form method=\"post\" action=\"/send/{}\">\n<input type=\"hidden\" \
         name=\"token\" value=\"{}\">\n<button type=\"submit\" name=\"decision\" \
         value=\"accept\">Accept</button>\n<button type=\"submit\" name=\"decision\" \
         value=\"decline\">Decline</button>\n</form>\n<p class=\"quiet\">A chat on this web \
         device asks to send this message. It was not sent yet. Accept sends it, and Decline \
         drops it. The subject is what the chat wrote: this page shows nothing else of the \
         message.</p>\n",
        escape(question),
        escape(id),
        escape(token),
    );
    page(
        StatusCode::OK,
        "send_approval_asked",
        "Approve and send this handoff?",
        &body,
    )
}

/// The page after Accept for a message a chat wanted to send. It names the
/// message and nothing else of it.
pub(crate) fn sent_as_approved(id: &str) -> Response {
    let body = format!(
        "<p>Sent <code>{}</code>, approved. A session on the device it names can accept it once \
         without anyone being asked there.</p>\n<p>You can go back to your chat.</p>\n",
        escape(id)
    );
    page(StatusCode::OK, "sent_approved", "Sent", &body)
}

/// The page after Decline for a message a chat wanted to send.
pub(crate) fn send_declined() -> Response {
    page(
        StatusCode::OK,
        "send_declined",
        "Not sent",
        "<p>Not approved. Nothing was sent, and the message was dropped.</p>\n",
    )
}

/// The page after an Accept that could not be carried out. `why` holds
/// nothing of the message.
pub(crate) fn not_sent(why: &str) -> Response {
    let body = format!("<p>Not sent: {}</p>\n", escape(why));
    page(StatusCode::CONFLICT, "not_sent", "Not sent", &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_written_as_text_and_never_as_markup() {
        assert_eq!(
            escape("<script>alert(\"x\")</script> & 'y'"),
            "&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;y&#39;"
        );
        assert_eq!(escape("plain text"), "plain text");
        let whole = document("a <b> title", "", "<p>body</p>\n");
        assert!(whole.contains("<title>a &lt;b&gt; title</title>"));
        assert!(whole.contains("<h1>a &lt;b&gt; title</h1>"));
        // No script, no image and no address of another site.
        for outside in ["<script", "<img", "<link", "http://", "https://", "url("] {
            assert!(!whole.contains(outside), "{outside}");
        }
    }

    /// Section 14: "asks `Connect this chat to handoff as <address>? `". A
    /// test that is kept with the specification holds its text to these
    /// words.
    #[test]
    fn the_connect_question_is_the_one_of_section_14() {
        assert_eq!(
            connect_question("finley@hub.example"),
            "Connect this chat to handoff as finley@hub.example? "
        );
    }

    #[test]
    fn bad_form_returns_400_with_explicit_reason() {
        let response = bad_form();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.extensions().get::<Reason>(),
            Some(&Reason("bad_form"))
        );
    }
}
