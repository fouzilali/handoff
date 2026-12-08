//! Targets: the device and the named session a message is meant for
//! (section 7, Targets; section 5, `to_device`, `to_session` and
//! `from_session`).
//!
//! A message without a target is offered to every session of the recipient.
//! A sender may name, in a message to its own account, one device and one
//! named session on that device, by their address forms (section 4, How
//! people write an address): `macbook@finley` or `macbook.api@finley`. To
//! another account it may name the account alone. The hub cannot read a
//! target and offers the message to every device as it does any other. The
//! devices keep to it, and this module is where a device decides:
//!
//! - [`is_offered_here`]: whether this device offers a message to its
//!   sessions at all. A message whose `to_device` is another device is kept
//!   out of their sight: no notice, not in a session's inbox, and a
//!   session's accept is refused.
//! - [`is_offered_to`]: whether one session is offered a message. On the
//!   named device a message with `to_session` is offered only to the
//!   sessions of that named session.
//! - [`refusal_for_session`]: what a session is told when it asks for a
//!   message that is not offered to it.
//!
//! A receiving device ignores a target in a message from another account:
//! such a message is stored without one, and is offered as any other.
//!
//! A person at the terminal is never a session: `handoff inbox` lists every
//! message that waits, with the device or the named session it is for
//! ([`shown_as`]), and `handoff accept` is not held to a target.
//!
//! A target narrows where a message is offered and nothing else. It never
//! opens anything: who may claim on the hub and what a person must approve
//! stay as they are (section 7, Targets, last item).
//!
//! The sending side is here too: [`pick_device`] reads what a sender named
//! against the account's verified device list, and [`list_in_use`] gets
//! that list.

use handoff_core::address::address_form;
use handoff_core::devicelist::{Device, DeviceList};
use handoff_core::ids::{Address, DeviceId};

use crate::daemon::core::Core;
use crate::daemon::lists::{self, Verified};
use crate::daemon::protocol::{ErrorCode, IpcError};
use crate::framing::target_name;
use crate::store::Message;

/// The address form of a device of the account's list: of its name, or of
/// its id when its name gives nothing (section 4, How people write an
/// address).
pub(crate) fn device_form(device: &Device) -> String {
    address_form(&device.name)
        .or_else(|| address_form(device.id.as_str()))
        .unwrap_or_default()
}

/// True when this device offers the message to its sessions: it names no
/// device, or it names this one.
pub(crate) fn is_offered_here(message: &Message, this_device: &DeviceId) -> bool {
    message
        .to_device
        .as_ref()
        .is_none_or(|device| device == this_device)
}

/// True when a session of the named session `named` is offered the message
/// on this device: the message is offered here, and it names no named
/// session or names this one.
///
/// The caller leaves out the session that sent a message to its own account
/// (section 7, "Own sessions"): that rule is about one session, and this one
/// about every session of a named session.
pub(crate) fn is_offered_to(message: &Message, this_device: &DeviceId, named: &str) -> bool {
    is_offered_here(message, this_device)
        && message
            .offered_session()
            .is_none_or(|target| target == named)
}

/// What a session is told when it asks for a message that is not offered to
/// it, or `None` when the message is offered to it.
///
/// The text holds the message's id and, for a message that is for another
/// device, that device's name as this account's own verified device list
/// has it. It holds nothing else of the message: not the subject, not the
/// device id the header carries, and not the id of the named session it
/// names.
///
/// `named` is the named session of the session that asks, or `None` for a
/// session that has none: it is offered no message that names one.
/// `own_list` is the last verified device list of this account, when the
/// device holds one.
pub(crate) fn refusal_for_session(
    message: &Message,
    this_device: &DeviceId,
    named: Option<&str>,
    own_list: Option<&DeviceList>,
) -> Option<IpcError> {
    let id = &message.id;
    if let Some(device) = message
        .to_device
        .as_ref()
        .filter(|device| *device != this_device)
    {
        let text = match own_list.and_then(|list| list.device(device)) {
            Some(listed) => format!(
                "{id} is for the device {} of this account. It is offered there, and not on \
                 this device. Nothing of it was returned",
                target_name(&listed.name),
            ),
            None => format!(
                "{id} is for another device, which is not on this account's device list. It is \
                 not offered on this device. Nothing of it was returned"
            ),
        };
        return Some(IpcError::new(ErrorCode::Forbidden, text));
    }
    let offered = match named {
        Some(named) => is_offered_to(message, this_device, named),
        None => message.offered_session().is_none(),
    };
    if !offered {
        return Some(IpcError::new(
            ErrorCode::Forbidden,
            format!(
                "{id} is for another session of this device, and is not offered to this one. \
                 Nothing of it was returned"
            ),
        ));
    }
    None
}

/// What a message is shown to be for in `handoff inbox` (section 9,
/// `inbox`): `macbook`, the address form of the device it names, or
/// `macbook.api` when it also names a named session this device knows by
/// `session_name`. `None` for a message without a target. A device that is
/// not on `list` is shown by its id.
#[cfg(test)]
pub(crate) fn shown_as(
    message: &Message,
    list: Option<&DeviceList>,
    session_name: Option<&str>,
) -> Option<String> {
    shown_as_on(message, None, list, session_name)
}

/// Like [`shown_as`], falling back to `this_device` when a cross-account reply
/// is routed locally via `local_target_session` without an external `to_device`.
pub(crate) fn shown_as_on(
    message: &Message,
    this_device: Option<&DeviceId>,
    list: Option<&DeviceList>,
    session_name: Option<&str>,
) -> Option<String> {
    let device = message
        .to_device
        .as_ref()
        .or_else(|| message.local_target_session.as_ref().and(this_device))?;
    let device = match list.and_then(|list| list.device(device)) {
        Some(listed) => device_form(listed),
        None => device.to_string(),
    };
    Some(match (message.offered_session(), session_name) {
        (Some(_), Some(name)) => format!("{device}.{name}"),
        _ => device,
    })
}

fn invalid(text: impl Into<String>) -> IpcError {
    IpcError::new(ErrorCode::Invalid, text)
}

/// Section 7, Targets: to another account a sender names the account only.
pub(crate) fn target_in_another_account() -> IpcError {
    invalid(
        "only a device or a session of your own account can be named. Send to the person by \
         their handle alone, and they accept it in the session they want. Nothing was sent",
    )
}

/// Section 7, Targets: a named session that this device does not know.
pub(crate) fn no_such_session() -> IpcError {
    invalid(
        "no session of that name is known on that device. A session is known once it has been \
         open there, as `handoff status` lists it. Nothing was sent",
    )
}

pub(crate) fn approval_without_device() -> IpcError {
    invalid(
        "a message can be approved where it is sent only for one device of your own account. \
         Name the device too, as in macbook@you. Nothing was sent",
    )
}

pub(crate) fn approval_for_another_account() -> IpcError {
    invalid(
        "a message can be approved where it is sent only when it goes to your own account. A \
         message to another account is approved where it arrives. Nothing was sent",
    )
}

pub(crate) fn approval_for_another_device() -> IpcError {
    invalid(
        "a message that was approved where it is sent names its device by the id the person \
         was shown, and that id is not what was given. Nothing was sent",
    )
}

/// The device of `list` that `named` names: its id, the address form of its
/// id, as in `dev-7k2m9q4x1c8p`, or its address form (section 4, How people
/// write an address). A form that two devices of the list share names
/// nothing.
pub(crate) fn pick_device(list: &DeviceList, named: &str) -> Result<DeviceId, IpcError> {
    let by_id = list.devices.iter().find(|device| {
        device.id.as_str() == named || address_form(device.id.as_str()).as_deref() == Some(named)
    });
    if let Some(device) = by_id {
        return Ok(device.id.clone());
    }
    let mut with_that_name = list
        .devices
        .iter()
        .filter(|device| device_form(device) == named);
    match (with_that_name.next(), with_that_name.next()) {
        (Some(device), None) => Ok(device.id.clone()),
        (Some(_), Some(_)) => Err(invalid(
            "two devices of your account have that name, so it names neither. Name the device \
             by its id instead, as in dev-7k2m9q4x1c8p@you, with the id `handoff devices` lists. \
             Nothing was sent",
        )),
        (None, _) => Err(invalid(
            "no device of that name is on your account's verified device list. Nothing was sent",
        )),
    }
}

pub(crate) async fn list_in_use(core: &Core, to: &Address) -> Option<Verified> {
    let own = to == core.address();
    let fresh = if own {
        lists::own_in_use(core).await
    } else {
        lists::contact_in_use(core, to.handle()).await
    };
    match fresh {
        Ok(list) => Some(list),
        Err(_) => lists::stored(core, to.handle()).await.ok().flatten(),
    }
}

pub(crate) fn no_list_to_check_against() -> IpcError {
    IpcError::new(
        ErrorCode::HubUnreachable,
        "the account's device list could not be fetched and verified, so the device that was \
         named cannot be checked. Nothing was sent",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Direction;
    use crate::store::testing::{Party, message};
    use handoff_core::devicelist::Device;
    use handoff_core::encoding::B64;
    use handoff_core::time::Timestamp;

    fn device_id(n: u8) -> DeviceId {
        DeviceId::parse(&format!("dev_{:012}", n)).unwrap()
    }

    /// A list of the account `finley` with these devices, by id and name.
    fn list(devices: &[(u8, &str)]) -> DeviceList {
        let party = Party::new("finley");
        let devices = devices
            .iter()
            .map(|(n, name)| Device {
                id: device_id(*n),
                name: (*name).to_owned(),
                sign_pk: party.device_key.verifying_key(),
                box_pk: B64(vec![5; 33]),
                added_at: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
            })
            .collect();
        DeviceList::first(
            party.handle.clone(),
            party.account_key.verifying_key(),
            devices,
            Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
        )
    }

    /// An incoming message with this target.
    fn targeted(to_device: Option<u8>, to_session: Option<&str>) -> Message {
        let (sender, me) = (Party::new("elena"), Party::new("finley"));
        let mut message = message(&sender, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        message.to_device = to_device.map(device_id);
        message.to_session = to_session.map(str::to_owned);
        message
    }

    /// Section 7, Targets: "A message without a target is offered to every
    /// session of the recipient".
    #[test]
    fn a_message_without_a_target_is_offered_to_every_session_everywhere() {
        let plain = targeted(None, None);
        for device in [device_id(1), device_id(2)] {
            assert!(is_offered_here(&plain, &device));
            for named in ["sid_api000000000", "sid_server000000", ""] {
                assert!(is_offered_to(&plain, &device, named));
                assert!(refusal_for_session(&plain, &device, Some(named), None).is_none());
            }
        }
        assert_eq!(shown_as(&plain, None, None), None);
    }

    /// Section 7, Targets: "A message with `to_device` is offered on that
    /// device alone".
    #[test]
    fn a_message_for_a_device_is_offered_on_that_device_alone() {
        let for_one = targeted(Some(1), None);
        assert!(is_offered_here(&for_one, &device_id(1)));
        assert!(!is_offered_here(&for_one, &device_id(2)));
        // On that device, to every session.
        assert!(is_offered_to(&for_one, &device_id(1), "sid_api000000000"));
        assert!(is_offered_to(&for_one, &device_id(1), "sid_web000000000"));
        // On another device, to none.
        assert!(!is_offered_to(&for_one, &device_id(2), "sid_api000000000"));
    }

    /// Section 7, Targets: a message that also has `to_session` is offered,
    /// on that device, "only to the sessions of that named session".
    #[test]
    fn a_message_for_a_named_session_is_offered_only_to_its_sessions() {
        let for_api = targeted(Some(1), Some("sid_api000000000"));
        assert!(is_offered_here(&for_api, &device_id(1)));
        assert!(is_offered_to(&for_api, &device_id(1), "sid_api000000000"));
        for other in [
            "sid_web000000000",
            "sid_API000000000",
            "sid_api000000000 ",
            "sid_macbook00000",
            "",
        ] {
            assert!(!is_offered_to(&for_api, &device_id(1), other), "{other:?}");
        }
        // The label counts on the named device only.
        assert!(!is_offered_to(&for_api, &device_id(2), "sid_api000000000"));
    }

    /// Section 7, Targets: the `handoff_accept` of another device "refuses
    /// it and says which device it is for". The refusal holds the id and
    /// that device's name, and nothing of the message.
    #[test]
    fn the_refusal_names_the_device_and_nothing_the_sender_wrote() {
        let own = list(&[(1, "macbook"), (2, "build server")]);
        let mut for_two = targeted(Some(2), Some("secret label from the sender"));
        for_two.subject = "A subject nobody approved".to_owned();

        let refusal = refusal_for_session(
            &for_two,
            &device_id(1),
            Some("sid_api000000000"),
            Some(&own),
        )
        .unwrap();
        assert_eq!(refusal.code, ErrorCode::Forbidden);
        assert_eq!(
            refusal.message,
            format!(
                "{} is for the device build server of this account. It is offered there, and \
                 not on this device. Nothing of it was returned",
                for_two.id
            )
        );
        // The name is all that is said of the device: not the id the header
        // carries.
        assert!(!refusal.message.contains(device_id(2).as_str()));
        assert!(!refusal.message.contains("secret label"));
        assert!(!refusal.message.contains("subject"));
        assert!(!refusal.message.contains("elena"));

        // A device this account's list does not name has no name to say,
        // and what the header named is not repeated.
        let unknown = targeted(Some(9), None);
        let refusal = refusal_for_session(
            &unknown,
            &device_id(1),
            Some("sid_api000000000"),
            Some(&own),
        )
        .unwrap();
        assert!(
            refusal
                .message
                .contains("is not on this account's device list"),
            "{}",
            refusal.message
        );
        assert!(!refusal.message.contains(device_id(9).as_str()));
        // The same without a list.
        let refusal =
            refusal_for_session(&for_two, &device_id(1), Some("sid_api000000000"), None).unwrap();
        assert!(!refusal.message.contains(device_id(2).as_str()));
        assert!(!refusal.message.contains("secret label"));
    }

    /// Section 7, Targets: on the named device, a session with another
    /// label cannot accept. What it is told names nothing but the id.
    #[test]
    fn the_refusal_for_another_session_names_only_the_id() {
        let own = list(&[(1, "macbook")]);
        let for_api = targeted(Some(1), Some("sid_api000000000"));
        assert!(
            refusal_for_session(
                &for_api,
                &device_id(1),
                Some("sid_api000000000"),
                Some(&own)
            )
            .is_none()
        );
        let refusal = refusal_for_session(
            &for_api,
            &device_id(1),
            Some("sid_web000000000"),
            Some(&own),
        )
        .unwrap();
        assert_eq!(refusal.code, ErrorCode::Forbidden);
        assert_eq!(
            refusal.message,
            format!(
                "{} is for another session of this device, and is not offered to this one. \
                 Nothing of it was returned",
                for_api.id
            )
        );
        assert!(!refusal.message.contains("sid_api000000000"));
        // A session without a label is offered no message that names one.
        assert!(refusal_for_session(&for_api, &device_id(1), None, Some(&own)).is_some());
        assert!(refusal_for_session(&targeted(Some(1), None), &device_id(1), None, None).is_none());
    }

    /// A device name with characters that would start a line of their own
    /// is cleaned before it is said.
    #[test]
    fn a_device_name_in_a_refusal_is_one_clean_line() {
        let own = list(&[(1, "macbook"), (2, "build\u{200B}  server")]);
        let for_two = targeted(Some(2), None);
        let refusal = refusal_for_session(
            &for_two,
            &device_id(1),
            Some("sid_api000000000"),
            Some(&own),
        )
        .unwrap();
        assert!(
            refusal
                .message
                .contains("is for the device build server of this account"),
            "{}",
            refusal.message
        );
    }

    /// Section 9, `inbox`: "A message with a target also says `for macbook`
    /// or `for macbook.api`": the device's address form, and the named
    /// session's name when this device knows it.
    #[test]
    fn a_listing_says_the_device_or_the_named_session_in_address_form() {
        let own = list(&[(1, "macbook"), (2, "build server")]);
        assert_eq!(
            shown_as(&targeted(Some(2), None), Some(&own), None).as_deref(),
            Some("build-server")
        );
        assert_eq!(
            shown_as(
                &targeted(Some(2), Some("sid_api000000000")),
                Some(&own),
                Some("api")
            )
            .as_deref(),
            Some("build-server.api")
        );
        // A named session this device does not know: the device alone.
        assert_eq!(
            shown_as(
                &targeted(Some(2), Some("sid_api000000000")),
                Some(&own),
                None
            )
            .as_deref(),
            Some("build-server")
        );
        // A device the list does not name, or no list: the id.
        assert_eq!(
            shown_as(&targeted(Some(9), None), Some(&own), None),
            Some(device_id(9).to_string())
        );
        assert_eq!(
            shown_as(&targeted(Some(2), None), None, None),
            Some(device_id(2).to_string())
        );
    }

    /// Section 4, How people write an address: a device is named by its
    /// address form, and the client writes the id. Its id, and the address
    /// form of its id, name it too.
    #[test]
    fn a_device_is_named_by_its_address_form_or_by_its_id() {
        let theirs = list(&[(1, "macbook"), (2, "Build Server")]);
        assert_eq!(pick_device(&theirs, "macbook").unwrap(), device_id(1));
        assert_eq!(pick_device(&theirs, "build-server").unwrap(), device_id(2));
        assert_eq!(
            pick_device(&theirs, device_id(2).as_str()).unwrap(),
            device_id(2)
        );
        assert_eq!(
            pick_device(&theirs, &device_id(2).as_str().replace('_', "-")).unwrap(),
            device_id(2)
        );
        // A name as the list writes it, and not in address form, names
        // nothing.
        assert!(pick_device(&theirs, "Build Server").is_err());
    }

    /// Section 4: "A device name ... that two of the account's devices ...
    /// share, in address form, names nothing". The id still names one of
    /// them.
    #[test]
    fn a_name_two_devices_share_is_refused() {
        let theirs = list(&[(1, "macbook"), (2, "MacBook"), (3, "server")]);
        let refusal = pick_device(&theirs, "macbook").unwrap_err();
        assert_eq!(refusal.code, ErrorCode::Invalid);
        assert!(
            refusal
                .message
                .starts_with("two devices of your account have that name"),
            "{}",
            refusal.message
        );
        assert_eq!(
            pick_device(&theirs, device_id(2).as_str()).unwrap(),
            device_id(2)
        );
        assert_eq!(pick_device(&theirs, "server").unwrap(), device_id(3));
    }

    /// Section 7, Targets: "a device that is not on the account's verified
    /// list" is refused before anything is sent.
    #[test]
    fn a_device_that_is_not_on_the_list_is_refused() {
        let theirs = list(&[(1, "macbook")]);
        for named in [
            device_id(7).as_str(),
            "server",
            "Macbook",
            "macbook ",
            "",
            "dev_",
        ] {
            let refusal = pick_device(&theirs, named).unwrap_err();
            assert_eq!(refusal.code, ErrorCode::Invalid, "{named:?}");
            assert!(
                refusal.message.starts_with("no device of that name"),
                "{}",
                refusal.message
            );
            // What was named is not repeated.
            if !named.is_empty() {
                assert!(!refusal.message.contains(named), "{}", refusal.message);
            }
        }
    }

    /// A device whose name is the id of another device is still reached by
    /// its own id, and the id names the device that has it.
    #[test]
    fn an_id_on_the_list_is_that_device_whatever_the_names_are() {
        let second = device_id(2);
        let theirs = list(&[(1, second.as_str()), (2, "server")]);
        assert_eq!(pick_device(&theirs, second.as_str()).unwrap(), second);
        assert_eq!(
            pick_device(&theirs, device_id(1).as_str()).unwrap(),
            device_id(1)
        );
    }
}
