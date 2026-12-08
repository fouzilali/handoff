//! The card: the one resource a client that shows MCP Apps is given with a
//! tool's result (section 10, Cards).
//!
//! - The resource is `ui://handoff/card.html`, with the type
//!   `text/html;profile=mcp-app`. Both fronts offer it: the stdio front and
//!   the web device (section 14).
//! - It is one file, compiled into the binary, with its script and its
//!   style inside and no outside address in it. It asks for no domain: the
//!   resource carries no `_meta.ui.csp`, so a host gives it the restrictive
//!   default, which lets nothing in or out.
//! - `handoff_inbox`, `handoff_send`, `handoff_reply`, `handoff_accept`,
//!   `handoff_read_approved` and `handoff_status` name it in
//!   `_meta.ui.resourceUri` ([`crate::mcp::tools`]). What each of them
//!   gives the card to show is in [`crate::mcp::views`].
//!
//! # The extension
//!
//! This is the MCP Apps extension, specification of 26 January 2026
//! (<https://github.com/modelcontextprotocol/ext-apps/blob/main/specification/2026-01-26/apps.mdx>).
//! Of a resource it says: "URI MUST start with `ui://` scheme", "`mimeType`
//! MUST be `text/html;profile=mcp-app`", "Content MUST be provided via
//! either `text` (string) or `blob`", and "Host MUST use `resources/read` to
//! fetch the referenced resource URI". Of a tool: "If `ui.resourceUri` is
//! present and host supports MCP Apps, host renders tool results using the
//! specified UI resource. If host does not support MCP Apps, tool behaves as
//! standard tool (text-only fallback)".
//!
//! The extension lets a server leave a card out of `resources/list`. This
//! one lists it: section 10 says the server offers it.

use rmcp::ErrorData as McpError;
use rmcp::model::{ListResourcesResult, ReadResourceResult, Resource, ResourceContents};

/// The address of the card (section 10, Cards).
pub const URI: &str = "ui://handoff/card.html";

/// The type of the card (section 10, Cards).
pub const MIME_TYPE: &str = "text/html;profile=mcp-app";

/// The card itself: one HTML file, with its script and its style inside.
pub const HTML: &str = include_str!("card.html");

/// The card as `resources/list` gives it.
fn resource() -> Resource {
    Resource::new(URI, "handoff card")
        .with_description(
            "Shows the result of a handoff tool to the person, and offers the next step as a \
             button.",
        )
        .with_mime_type(MIME_TYPE)
}

/// `resources/list`: the one resource.
pub(crate) fn list() -> ListResourcesResult {
    ListResourcesResult::with_all_items(vec![resource()])
}

/// `resources/read`: the card for its address, and for any other address
/// the error MCP has for a resource that does not exist (-32002).
pub(crate) fn read(uri: &str) -> Result<ReadResourceResult, McpError> {
    if uri != URI {
        return Err(McpError::resource_not_found("resource not found", None));
    }
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(HTML, URI).with_mime_type(MIME_TYPE),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Section 10, Cards: "The server offers one resource,
    /// `ui://handoff/card.html`, with the type `text/html;profile=mcp-app`".
    #[test]
    fn the_one_resource_is_the_card_with_its_type() {
        let listed = serde_json::to_value(list()).unwrap();
        let resources = listed["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 1, "{listed}");
        assert_eq!(resources[0]["uri"], "ui://handoff/card.html");
        assert_eq!(resources[0]["mimeType"], "text/html;profile=mcp-app");
        assert_eq!(resources[0]["name"], "handoff card");
        // It asks for no domain: nothing is declared for it.
        assert!(resources[0].get("_meta").is_none(), "{listed}");
        assert!(listed.get("nextCursor").is_none(), "{listed}");
    }

    #[test]
    fn the_card_is_read_by_its_address_and_nothing_else_is() {
        let read_it = serde_json::to_value(read(URI).unwrap()).unwrap();
        assert_eq!(
            read_it["contents"],
            json!([{ "uri": URI, "mimeType": MIME_TYPE, "text": HTML }])
        );
        for other in [
            "",
            "ui://handoff/",
            "ui://handoff/card.htm",
            "ui://handoff/card.html/",
            "ui://handoff/../card.html",
            "UI://handoff/card.html",
            "file:///etc/passwd",
            "https://example.com/card.html",
        ] {
            let error = read(other).unwrap_err();
            assert_eq!(error.code.0, -32002, "{other}");
        }
    }

    /// "Content MUST be valid HTML5 document": the file opens as one, and
    /// is one script and one style, both inside it.
    #[test]
    fn the_card_is_one_html_file_with_one_script_and_one_style_inside() {
        assert!(HTML.starts_with("<!doctype html>"));
        assert!(HTML.contains("<html lang=\"en\">"));
        assert!(HTML.trim_end().ends_with("</html>"));
        assert_eq!(HTML.matches("<script>").count(), 1);
        assert_eq!(HTML.matches("<script").count(), 1);
        assert_eq!(HTML.matches("</script>").count(), 1);
        assert_eq!(HTML.matches("<style>").count(), 1);
        assert_eq!(HTML.matches("<style").count(), 1);
        // Small: a host fetches it for every chat.
        assert!(HTML.len() < 64 * 1024, "{}", HTML.len());
        // Plain ASCII, so that it reads the same whatever a host takes its
        // encoding to be.
        assert!(HTML.is_ascii());
    }

    /// The card's script: what stands between its one pair of tags.
    fn script() -> &'static str {
        let (_, after) = HTML.split_once("<script>").unwrap();
        after.split_once("</script>").unwrap().0
    }

    /// Every place where `call` is called in the script, as what follows
    /// its opening bracket.
    fn calls_of(call: &str) -> Vec<&'static str> {
        script().split(call).skip(1).collect()
    }

    /// The text literal a piece of the script begins with.
    fn first_literal(piece: &str) -> Option<&str> {
        piece
            .strip_prefix('"')?
            .split_once('"')
            .map(|(text, _)| text)
    }

    /// Section 10, Cards: "The card is one file with no outside address in
    /// it: its script and its style are inside, and it asks for no domain."
    /// Nothing in the file names an address, loads anything, or reaches
    /// the network or what the browser keeps.
    #[test]
    fn the_card_names_no_address_and_reaches_nothing() {
        for outside in [
            "://",
            "http:",
            "//www",
            "src=",
            "href=",
            "srcset",
            "url(",
            "@import",
            "@font-face",
            "<link",
            "<img",
            "<iframe",
            "<object",
            "<embed",
            "<form",
            "<base",
            "<a ",
            "xmlns",
            "fetch(",
            "XMLHttpRequest",
            "WebSocket",
            "EventSource",
            "sendBeacon",
            "import(",
            "importScripts",
            "window.open",
            "location",
            "cookie",
            "localStorage",
            "sessionStorage",
            "indexedDB",
        ] {
            assert!(!HTML.contains(outside), "the card holds {outside}");
        }
        // The one thing that looks like an address is what the card checks
        // an approval page's address against, before it asks the chat to
        // open it.
        assert_eq!(HTML.matches("https").count(), 1);
        assert!(HTML.contains(r#"var ADDRESS = /^https?:\/\/[^\s"'<>]+$/;"#));
    }

    /// Section 10, Cards: "It writes every text it is given as text, never
    /// as markup, so a subject or a body cannot add an element or a script."
    /// The file uses nothing that reads a text as markup or as code, and no
    /// handler is written into its markup.
    #[test]
    fn the_card_uses_nothing_that_reads_a_text_as_markup_or_as_code() {
        for sink in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "setHTML",
            "document.write",
            "doc.write",
            "writeln",
            "DOMParser",
            "createContextualFragment",
            "createElementNS",
            "setAttributeNS",
            "srcdoc",
            "eval(",
            "Function(",
            "javascript:",
            "createTextNode",
            "insertBefore",
            "append(",
            "prepend(",
            "replaceWith",
            "replaceChildren",
            "cloneNode",
            "<template",
            "dataset",
            "cssText",
            "onclick",
            "onload",
            "onerror",
        ] {
            assert!(!HTML.contains(sink), "the card uses {sink}");
        }
        // A timer is given a function, never a text.
        assert_eq!(calls_of("setTimeout(").len(), 1);
        assert!(script().contains("window.setTimeout(alone, 1500);"));

        // One place makes an element, and one place gives an element its
        // text.
        assert_eq!(calls_of("createElement(").len(), 1);
        assert!(script().contains("var node = doc.createElement(tag);"));
        assert_eq!(
            script().matches("textContent").count(),
            2,
            "one in a comment"
        );
        assert!(script().contains("node.textContent = String(text);"));

        // Every element is one of these, named in the script itself.
        let allowed = [
            "div", "span", "p", "h1", "h2", "ul", "li", "dl", "dt", "dd", "pre", "section",
            "button",
        ];
        let made = calls_of("el(");
        assert!(made.len() > 40, "{}", made.len());
        for piece in made {
            // The function's own definition, and its mention in a comment.
            if piece.starts_with("tag, cls, text)") || piece.starts_with('`') {
                continue;
            }
            let tag = first_literal(piece).unwrap_or_else(|| panic!("el({piece:.40}"));
            assert!(allowed.contains(&tag), "the card makes a {tag}");
        }

        // An attribute is one of these, named in the script itself, and
        // never one that a browser runs or loads.
        let attributes = ["type", "disabled", "id", "tabindex", "data-theme"];
        let set = calls_of("setAttribute(");
        assert_eq!(set.len(), 5);
        for piece in set {
            let name = first_literal(piece).unwrap_or_else(|| panic!("setAttribute({piece:.40}"));
            assert!(attributes.contains(&name), "the card sets {name}");
        }
    }

    /// Section 10, Cards: "A button of the card does one of three things",
    /// and "The card calls no other tool." The only tools the file names
    /// are `handoff_inbox`, `handoff_status` and `handoff_approve`, and the
    /// only requests it makes of the chat are these.
    #[test]
    fn the_card_names_three_tools_and_four_requests() {
        let mut tools: Vec<&str> = HTML
            .split("handoff_")
            .skip(1)
            .map(|after| {
                let end = after
                    .find(|ch: char| !ch.is_ascii_lowercase() && ch != '_')
                    .unwrap_or(after.len());
                &after[..end]
            })
            .collect();
        tools.sort_unstable();
        tools.dedup();
        assert_eq!(tools, ["approve", "inbox", "status"]);

        let mut requests: Vec<&str> = calls_of("request(")
            .into_iter()
            .filter_map(first_literal)
            .collect();
        requests.sort_unstable();
        requests.dedup();
        assert_eq!(
            requests,
            ["tools/call", "ui/initialize", "ui/message", "ui/open-link"]
        );
        // Each call of a tool names it through one of the three.
        let called = calls_of(r#"request("tools/call", "#);
        assert_eq!(called.len(), 2);
        assert!(called[0].starts_with("{ name: tool, arguments: {} })"));
        assert!(called[1].starts_with("asked)"));
        assert!(script().contains("if (tool !== INBOX && tool !== STATUS) return;"));
        assert!(script().contains(
            "var asked = { name: APPROVE, arguments: { id: id, token: token, decision: choice } };"
        ));
        for other in [
            "resources/read",
            "ui/update-model-context",
            "ui/request-display-mode",
            "notifications/message",
        ] {
            assert!(!HTML.contains(other), "the card sends {other}");
        }
    }
}
