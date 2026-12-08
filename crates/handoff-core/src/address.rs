//! How people write an address (section 4, How people write an address).
//!
//! People see and type a short form: `finley` for an account,
//! `macbook@finley` for one of its devices and `macbook.api@finley` for one
//! named session on that device. The full address `handle@<hub>` stays what
//! is signed and sent, and this module never changes it: it only reads what
//! a person typed and writes what a person is shown.
//!
//! Device names and session names appear here in address form: 1 to 32
//! characters from `a-z`, `0-9` and `-`, starting and ending with a letter
//! or a digit. [`address_form`] makes that form from any name.

use crate::error::{Error, Result};
use crate::ids::{Address, Handle};

/// The most characters a name in address form has.
pub const MAX_NAME_CHARS: usize = 32;

/// The address form of a name: in lower case, with every run of characters
/// other than `a-z` and `0-9` made one `-`, cut to 32 characters, and
/// without a `-` at either end. `None` when nothing is left (section 4).
pub fn address_form(name: &str) -> Option<String> {
    let mut form = String::new();
    let mut dash = false;
    for c in name.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !form.is_empty() {
                form.push('-');
            }
            dash = false;
            form.push(c);
        } else {
            dash = true;
        }
    }
    form.truncate(MAX_NAME_CHARS);
    let form = form.trim_end_matches('-');
    (!form.is_empty()).then(|| form.to_owned())
}

/// True when `text` is a name in address form.
pub fn is_address_name(text: &str) -> bool {
    (1..=MAX_NAME_CHARS).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !text.starts_with('-')
        && !text.ends_with('-')
}

/// What a person typed as an address, read against the hub of the client
/// that reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// The account, with the client's own hub.
    pub account: Address,
    /// The device named, in address form, when one is.
    pub device: Option<String>,
    /// The named session named on that device, in address form, when one
    /// is. Only with `device`.
    pub session: Option<String>,
}

impl Written {
    /// Reads `handle`, `device@handle`, `device.session@handle` or
    /// `handle@<hub>`, where `<hub>` is `own_hub`, the host name of the
    /// client's own hub (section 4). `device@handle` and `handle@<hub>`
    /// look alike: the part after the `@` is the hub only when it is
    /// `own_hub` and the part before the `@` is a valid handle.
    pub fn parse(text: &str, own_hub: &str) -> Result<Self> {
        let invalid = || {
            Error::invalid(
                "address",
                "must be handle, device@handle or device.session@handle",
            )
        };
        let (before, after) = match text.split_once('@') {
            None => (None, text),
            Some((before, after)) => (Some(before), after),
        };
        if after.contains('@') {
            return Err(invalid());
        }
        let (named, handle) = match before {
            Some(before) if after == own_hub && Handle::parse(before).is_ok() => (None, before),
            Some(named) => (Some(named), after),
            None => (None, after),
        };
        let account = Address::new(Handle::parse(handle)?, own_hub)?;
        let (device, session) = match named {
            None => (None, None),
            Some(named) => match named.split_once('.') {
                None => (Some(named), None),
                Some((device, session)) => (Some(device), Some(session)),
            },
        };
        for name in device.iter().chain(session.iter()) {
            if !is_address_name(name) {
                return Err(invalid());
            }
        }
        Ok(Self {
            account,
            device: device.map(str::to_owned),
            session: session.map(str::to_owned),
        })
    }
}

/// How a person is shown an account, a device or a named session: the
/// handle alone, `device@handle` or `device.session@handle`, never with the
/// hub (section 4).
pub fn written(handle: &Handle, device: Option<&str>, session: Option<&str>) -> String {
    match (device, session) {
        (Some(device), Some(session)) => format!("{device}.{session}@{handle}"),
        (Some(device), None) => format!("{device}@{handle}"),
        _ => handle.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_form_lowers_joins_and_cuts() {
        for (name, form) in [
            ("macbook", Some("macbook")),
            ("MacBook Pro", Some("macbook-pro")),
            ("build server", Some("build-server")),
            ("my  project!!", Some("my-project")),
            ("--api--", Some("api")),
            ("a_b.c", Some("a-b-c")),
            ("Café", Some("caf")),
            ("dev_7k2m9q4x1c8p", Some("dev-7k2m9q4x1c8p")),
            ("", None),
            ("/", None),
            ("日本", None),
        ] {
            assert_eq!(address_form(name).as_deref(), form, "{name:?}");
        }
        let long = format!("{}-{}", "a".repeat(31), "b".repeat(10));
        let cut = address_form(&long).unwrap();
        assert_eq!(cut, "a".repeat(31));
        assert!(is_address_name(&cut));
        for name in ["x y", "A", "a-b", "9", &"z".repeat(40)] {
            assert!(is_address_name(&address_form(name).unwrap()), "{name:?}");
        }
    }

    #[test]
    fn a_name_in_address_form_has_its_characters_and_its_ends() {
        for ok in ["a", "api", "a-b", "9", "build-server", &"a".repeat(32)] {
            assert!(is_address_name(ok), "{ok:?}");
        }
        for bad in ["", "-a", "a-", "A", "a.b", "a_b", "a b", &"a".repeat(33)] {
            assert!(!is_address_name(bad), "{bad:?}");
        }
    }

    fn read(text: &str) -> Result<Written> {
        Written::parse(text, "handoff.fly")
    }

    #[test]
    fn the_three_forms_and_the_full_address_are_read() {
        let jude = Address::parse("jude@handoff.fly").unwrap();
        let plain = read("jude").unwrap();
        assert_eq!(
            (plain.account, plain.device, plain.session),
            (jude.clone(), None, None)
        );
        let full = read("jude@handoff.fly").unwrap();
        assert_eq!(
            (full.account, full.device, full.session),
            (jude.clone(), None, None)
        );
        let device = read("macbook@jude").unwrap();
        assert_eq!(device.account, jude);
        assert_eq!(device.device.as_deref(), Some("macbook"));
        assert_eq!(device.session, None);
        let session = read("macbook.api@jude").unwrap();
        assert_eq!(session.account, jude);
        assert_eq!(session.device.as_deref(), Some("macbook"));
        assert_eq!(session.session.as_deref(), Some("api"));
    }

    #[test]
    fn what_is_no_address_is_refused() {
        for bad in [
            "",
            "Jude",
            "jude@other.example",
            "macbook@jude@handoff.fly",
            "a.b.c@jude",
            ".api@jude",
            "macbook.@jude",
            "Mac Book@jude",
            "@jude",
            "jude@",
            "macbook/api@jude",
        ] {
            assert!(read(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_person_is_shown_no_hub() {
        let jude = Handle::parse("jude").unwrap();
        assert_eq!(written(&jude, None, None), "jude");
        assert_eq!(written(&jude, Some("macbook"), None), "macbook@jude");
        assert_eq!(
            written(&jude, Some("macbook"), Some("api")),
            "macbook.api@jude"
        );
        assert_eq!(written(&jude, None, Some("api")), "jude");
    }

    #[test]
    fn session_and_short_device_forms_parse_when_own_hub_is_a_valid_handle() {
        let localhost_account = Address::parse("localhost@localhost").unwrap();
        let jude = Address::parse("jude@localhost").unwrap();

        // Full address `handle@own_hub` still works when `before` is a valid handle.
        let full = Written::parse("jude@localhost", "localhost").unwrap();
        assert_eq!(
            (full.account, full.device, full.session),
            (jude, None, None)
        );

        // `device.session@localhost` is not a handle before `@`, so it parses as
        // device + session on the `localhost` account.
        let session = Written::parse("macbook.api@localhost", "localhost").unwrap();
        assert_eq!(session.account, localhost_account);
        assert_eq!(session.device.as_deref(), Some("macbook"));
        assert_eq!(session.session.as_deref(), Some("api"));

        // A 1- or 2-char device name (`a@localhost`, `ab@localhost`) is not a
        // valid handle (handles are 3..=32 chars), so it parses as device on `localhost`.
        let short_one = Written::parse("a@localhost", "localhost").unwrap();
        assert_eq!(short_one.account, localhost_account);
        assert_eq!(short_one.device.as_deref(), Some("a"));
        assert_eq!(short_one.session, None);

        let short_two = Written::parse("ab@localhost", "localhost").unwrap();
        assert_eq!(short_two.account, localhost_account);
        assert_eq!(short_two.device.as_deref(), Some("ab"));
        assert_eq!(short_two.session, None);

        for bad in [
            "-a@localhost",
            "@localhost",
            "a.b.c@localhost",
            "Mac@localhost",
        ] {
            assert!(Written::parse(bad, "localhost").is_err(), "{bad:?}");
        }
    }
}
