//! `handoff devices` and `handoff devices revoke <id>` (sections 4 and 9).
//!
//! Listing is a question to the daemon. Revoking is the one thing besides
//! `init` that needs the account key, and the key stays in this process
//! (section 9, `devices revoke`; section 11, requirement 2):
//!
//! 1. The command refuses to revoke the device it runs on, before it asks
//!    for anything. That device's pins could not be signed again: it is
//!    revoked from another device.
//! 2. It reads the account key here, from `HANDOFF_ACCOUNT_KEY` or a hidden
//!    prompt, never from an argument.
//! 3. It fetches the account's current device list with a request the key
//!    signs, and verifies the list with the key's public half over the bytes
//!    received before it uses anything of it. A list older than the one this
//!    device has seen is refused, and so is another list with the version of
//!    the one it has seen, and a later one that does not link to it: the
//!    command fetches the versions in between, and each must name the one
//!    before (section 4; section 11, requirement 4).
//! 4. When the device had added contacts, it names them and asks `Keep
//!    these contacts? [Y/n]`. With `n` or `no` they are removed. With any
//!    other answer, or with `--yes`, they are kept.
//! 5. It asks the daemon to sign what the revoked device had signed: the
//!    pins of the contacts that are kept again, a removal for each of the
//!    others, and that device's own removals again (section 4). That is all
//!    the daemon does: it never sees the key.
//! 6. Only then it signs the next version of the list, without the device,
//!    naming in `prev` the hash of the bytes the hub gave for the current
//!    one, and publishes it.
//! 7. Afterwards it says which contacts were kept and which were removed.
//!
//! The key is wiped when the command ends, however it ends.

use std::io;

use clap::Subcommand;
use handoff_core::Error as CoreError;
use handoff_core::devicelist::{DeviceList as SignedList, SignedDeviceList};
use handoff_core::ids::{DeviceId, Handle};
use handoff_core::time::Timestamp;

use crate::client::DaemonClient;
use crate::daemon::protocol::{Call, ContactsAdded, DeviceInfo, DeviceList, PinsResigned};
use crate::hub::{HubClient, HubError, codes, unix_now};
use crate::list_chain::{self, Refusal};
use crate::paths::Home;
use crate::setup::SetupError;
use crate::store::StoredDeviceList;
use crate::terminal;

use super::{Failure, hub_url, plain, print, set_up};

/// What is said to someone who tries to revoke the device they are on.
const OWN_DEVICE: &str = "this is the device this command runs on. It cannot revoke itself: its \
pins and removals could not be signed again. Revoke it from another device of the account";

/// The question about the contacts a revoked device had added (section 9).
const KEEP_QUESTION: &str = "Keep these contacts?";

/// The arguments of `handoff devices`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
}

/// What to do with the devices. Without one, they are listed.
#[derive(Debug, Subcommand)]
enum Action {
    /// Revoke a device, after asking for the account key
    #[command(
        after_help = "The account key is read from a hidden prompt, or from HANDOFF_ACCOUNT_KEY \
for this one command. It is never an argument."
    )]
    Revoke(RevokeArgs),
}

/// The arguments of `handoff devices revoke`.
#[derive(Debug, clap::Args)]
struct RevokeArgs {
    /// The device to revoke, as the list of devices shows it
    id: DeviceId,
    /// Revoke without asking first, and keep the contacts the device had added
    #[arg(long)]
    yes: bool,
}

/// Lists the account's devices, or revokes one.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    match args.action {
        None => {
            let mut daemon = DaemonClient::connect(home).await?;
            let list: DeviceList = daemon.call(Call::DevicesList).await?;
            print(&render(&list.devices))
        }
        Some(Action::Revoke(args)) => revoke(home, args).await,
    }
}

/// One line for each device: its id, its name, when it was added, and a
/// mark on the one the command runs on. `init` prints the same lines after
/// it has added a device (section 9, `init`).
pub(crate) fn render(devices: &[DeviceInfo]) -> String {
    let mut text = String::new();
    for device in devices {
        text.push_str(&format!(
            "{}  {}  added {}",
            device.id,
            plain(&device.name),
            device.added_at
        ));
        if device.this_device {
            text.push_str("  (this device)");
        }
        text.push('\n');
    }
    if text.is_empty() {
        text.push_str("No devices.\n");
    }
    text
}

async fn revoke(home: &Home, args: RevokeArgs) -> Result<(), Failure> {
    let config = set_up(home)?;
    // Section 9: refused before anything is asked for.
    if args.id == config.device_id {
        return Err(Failure::new(OWN_DEVICE));
    }
    if !args.yes && !terminal::is_interactive() {
        return Err(Failure::new(
            "there is no terminal to ask at. Pass --yes to revoke without being asked",
        ));
    }
    let hub = HubClient::new(hub_url(&config)?).map_err(hub_failure)?;

    // The account key is read in this process and never leaves it.
    let account_key =
        terminal::read_account_key().map_err(|error| Failure::new(error.to_string()))?;
    let signing_key = account_key.signing_key();
    let account_pk = signing_key.verifying_key();

    // The daemon knows the newest list this device has seen. A hub that
    // answers with an older one, with another one under the same version,
    // or with a later one that does not link to it, could bring a revoked
    // device back.
    let mut daemon = DaemonClient::connect(home).await?;
    let seen: DeviceList = daemon.call(Call::DevicesList).await?;
    let seen = StoredDeviceList {
        signed: seen.signed,
        highest_version: seen.version,
    };

    let signed = hub
        .device_list_as_account(&config.handle, &signing_key)
        .await
        .map_err(hub_failure)?;
    // The versions between the list this device has seen and the hub's are
    // fetched with requests the account key signs.
    let current = list_chain::verify(&signed, &config.handle, &account_pk, Some(&seen), |n| {
        hub.device_list_version_as_account(&config.handle, &signing_key, n)
    })
    .await
    .map_err(|refusal| match refusal {
        Refusal::List(error) => unusable(error),
        Refusal::Hub(error) => hub_failure(error),
    })?;
    let Some(device) = current.device(&args.id) else {
        return Err(Failure::new(format!(
            "{} is not a device of {}. Nothing was changed",
            args.id, config.handle
        )));
    };
    let name = plain(&device.name);

    if !args.yes {
        let question = format!("Revoke {name} ({})?", args.id);
        let approved = terminal::confirm(&question, &mut io::stdin().lock(), &mut io::stdout())
            .map_err(|error| Failure::new(format!("could not read the answer: {error}")))?;
        if !approved {
            return print("Not revoked.\n");
        }
    }

    // Section 9: when the device had added contacts, they are named and the
    // person chooses whether they are kept. With `--yes` they are kept, and
    // nothing is asked.
    let remove = if args.yes {
        Vec::new()
    } else {
        let added: ContactsAdded = daemon
            .call(Call::DevicesContactsAdded {
                device: args.id.clone(),
            })
            .await?;
        if added.contacts.is_empty() {
            Vec::new()
        } else {
            print(&added_contacts(&name, &added.contacts))?;
            let keep = terminal::confirm_unless_no(
                KEEP_QUESTION,
                &mut io::stdin().lock(),
                &mut io::stdout(),
            )
            .map_err(|error| Failure::new(format!("could not read the answer: {error}")))?;
            if keep { Vec::new() } else { added.contacts }
        }
    };

    // Section 4: what the device had signed is signed first, by this device,
    // before the device leaves the list: the pins of the contacts that are
    // kept again, a removal for each of the others, and the removals that
    // device had signed again. The daemon says which contacts those are.
    let resigned: PinsResigned = daemon
        .call(Call::DevicesResignPins {
            revoked: args.id.clone(),
            remove,
        })
        .await?;

    let next = without(&current, &signed, &args.id)?;
    let next_signed = next.sign(&signing_key).map_err(|error| {
        Failure::new(format!("the next device list could not be made: {error}"))
    })?;
    if let Err(error) = hub
        .publish_device_list(&config.handle, &signing_key, &next_signed)
        .await
    {
        // An answer that did not arrive says nothing about what the hub
        // did. If it now holds the very list that was sent, it stored it.
        let stored = outcome_unknown(&error)
            && hub
                .device_list_as_account(&config.handle, &signing_key)
                .await
                .is_ok_and(|held| held == next_signed);
        if !stored {
            return Err(publish_failure(error));
        }
    }

    // Afterwards the contacts the device had added are named once more,
    // with what became of them.
    print(&format!(
        "Revoked {name} ({}). The account's device list is now version {}.\n{}{}",
        args.id,
        next.version,
        kept_contacts(&resigned.contacts),
        removed_contacts(&resigned.removed)
    ))
}

/// The line that names the contacts a device had added, before the person
/// is asked whether they are kept (section 9, `devices revoke`).
///
/// A device that someone else got hold of may have added contacts of its
/// own. This line is where the person sees them.
fn added_contacts(name: &str, contacts: &[Handle]) -> String {
    let names: Vec<&str> = contacts.iter().map(Handle::as_str).collect();
    match names.as_slice() {
        [only] => format!("{name} had added this contact: {only}.\n"),
        several => format!("{name} had added these contacts: {}.\n", several.join(", ")),
    }
}

/// The line that names the contacts a revoked device had added which were
/// removed, each with a signed removal (section 4). Nothing when there are
/// none.
fn removed_contacts(contacts: &[Handle]) -> String {
    match contacts {
        [] => String::new(),
        [only] => format!("The contact it had added was removed: {only}.\n"),
        several => {
            let names: Vec<&str> = several.iter().map(Handle::as_str).collect();
            format!(
                "The contacts it had added were removed: {}.\n",
                names.join(", ")
            )
        }
    }
}

/// The line that names the contacts a revoked device had added, which are
/// kept (section 4), so that the person can remove one they do not know
/// (section 9, `devices revoke`). It says how. Nothing when there are none.
///
/// A device that someone else got hold of may have added contacts of its
/// own. With `--yes` nothing was asked about them, so this line is where the
/// person sees them.
fn kept_contacts(contacts: &[Handle]) -> String {
    match contacts {
        [] => String::new(),
        [only] => format!(
            "The contact it had added is kept: {only}. `handoff contacts remove {only}` removes \
             it if you do not know it.\n"
        ),
        several => {
            let names: Vec<&str> = several.iter().map(Handle::as_str).collect();
            format!(
                "The contacts it had added are kept: {}. `handoff contacts remove <handle>` \
                 removes one you do not know.\n",
                names.join(", ")
            )
        }
    }
}

/// The next version of a device list, without one device (section 4).
///
/// `current` is what verifying `signed` returned, and `signed` holds the
/// exact bytes the hub gave for the current list: the next list names their
/// hash in `prev`.
fn without(
    current: &SignedList,
    signed: &SignedDeviceList,
    device: &DeviceId,
) -> Result<SignedList, Failure> {
    let issued_at = Timestamp::from_unix(unix_now())
        .map_err(|error| Failure::new(format!("this machine's clock is unusable: {error}")))?;
    let mut devices = current.devices.clone();
    devices.retain(|listed| listed.id != *device);
    current
        .next(signed, devices, issued_at)
        .map_err(|_| Failure::new("the device list's version cannot be followed by another"))
}

/// What is said of a list the hub gave that broke a rule of section 4.
///
/// The list was verified over the bytes received, against the public half
/// of the key that was given, and held against the newest list this device
/// has seen, as the daemon reports it (section 11, requirements 3 and 4). A
/// list that is older is refused. So is one with the same version that is
/// not that same list, byte for byte, and a later one that does not link to
/// it: signing the next version from any of them could put a revoked device
/// back on the list. No answer repeats anything of the list.
fn unusable(error: CoreError) -> Failure {
    match error {
        CoreError::BadSignature | CoreError::Mismatch { what: "account_pk" } => wrong_key(),
        CoreError::Rollback { .. } => Failure::new(
            "the hub gave a device list that is older than the one this device has seen. \
             Nothing was changed",
        ),
        CoreError::VersionReused { version } => Failure::new(format!(
            "the hub gave another device list than the one this device has seen at version \
             {version}. Two lists carry one version: either the hub lied, or the account \
             key was used somewhere else. Nothing was changed"
        )),
        CoreError::NotLinked { held, got } => Failure::new(format!(
            "the hub gave device list version {got}, which does not link to version {held}, \
             the one this device has seen: a version in between is missing or does not name \
             the one before it. Either the hub lied or does not have those versions, or the \
             account key was used somewhere else. Nothing was changed"
        )),
        _ => Failure::new(
            "the hub gave a device list for this account that cannot be used. Nothing was \
             changed",
        ),
    }
}

/// [`list_chain::judge`] with what the command says of a refusal, for a
/// list that is not more than one version ahead of the one this device has
/// seen, so that the hub is not asked again.
#[cfg(test)]
fn verified(
    signed: &SignedDeviceList,
    handle: &Handle,
    account_pk: &handoff_core::keys::VerifyingKey,
    seen: &StoredDeviceList,
) -> Result<SignedList, Failure> {
    match list_chain::judge(signed, handle, account_pk, Some(seen)) {
        Ok(list_chain::Judged::Accepted(list)) => Ok(list),
        Ok(list_chain::Judged::Ahead(_)) => panic!("the list is more than one version ahead"),
        Err(error) => Err(unusable(error)),
    }
}

/// The same words `init` has for a key that is not this account's.
fn wrong_key() -> Failure {
    Failure::new(SetupError::WrongAccountKey.to_string())
}

/// What a refusal of the hub means for the person.
fn hub_failure(error: HubError) -> Failure {
    if error.is_code(codes::UNAUTHORIZED) {
        wrong_key()
    } else {
        Failure::new(error.to_string())
    }
}

/// What a refused publication means for the person.
fn publish_failure(error: HubError) -> Failure {
    if error.is_code(codes::VERSION_CONFLICT) {
        Failure::new(
            "the account's device list changed while the device was being revoked. Nothing was \
             revoked. Try again",
        )
    } else if outcome_unknown(&error) {
        Failure::new(format!(
            "{error}. Run `handoff devices` to see whether the device is still listed"
        ))
    } else {
        hub_failure(error)
    }
}

/// True when a failed request may still have been carried out by the hub:
/// no answer arrived, something other than the hub answered, or the hub
/// said that it failed, which it can say after its write is committed.
fn outcome_unknown(error: &HubError) -> bool {
    matches!(
        error,
        HubError::Unreachable { .. } | HubError::Unexpected { .. }
    ) || error.is_code(codes::INTERNAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::devicelist::Device;
    use handoff_core::encoding::{B64, Sha256Hex};
    use handoff_core::keys::{AccountKey, SigningKey};

    fn handle() -> Handle {
        Handle::parse("finley").unwrap()
    }

    fn device(id: &str, name: &str) -> Device {
        Device {
            id: DeviceId::parse(id).unwrap(),
            name: name.to_owned(),
            sign_pk: SigningKey::generate().verifying_key(),
            box_pk: B64(vec![5; 33]),
            added_at: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
        }
    }

    /// A list at `version`. Above version 1 it names a list before it that
    /// nobody has.
    fn list(account_key: &AccountKey, version: u64) -> SignedList {
        SignedList {
            v: 1,
            handle: handle(),
            account_pk: account_key.verifying_key(),
            version,
            prev: (version != 1).then_some(Sha256Hex([0x11; 32])),
            devices: vec![
                device("dev_7k2m9q4x1c8p", "macbook"),
                device("dev_a1b2c3d4e5f6", "a-name-only-the-list-holds"),
            ],
            issued_at: Timestamp::parse("2026-11-24T10:00:00Z").unwrap(),
        }
    }

    /// The newest list this device has seen, as the daemon answers it to
    /// `devices.list`: `signed`, with this version.
    fn seen(version: u64, signed: &SignedDeviceList) -> StoredDeviceList {
        StoredDeviceList {
            signed: signed.clone(),
            highest_version: version,
        }
    }

    #[test]
    fn the_listing_marks_this_device() {
        let account_key = AccountKey::generate();
        let listing = DeviceList {
            handle: handle(),
            version: 2,
            devices: vec![
                DeviceInfo {
                    id: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
                    name: "macbook".to_owned(),
                    added_at: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
                    this_device: true,
                },
                DeviceInfo {
                    id: DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
                    name: "build server".to_owned(),
                    added_at: Timestamp::parse("2026-11-24T10:00:00Z").unwrap(),
                    this_device: false,
                },
            ],
            signed: list(&account_key, 2)
                .sign(&account_key.signing_key())
                .unwrap(),
        };
        assert_eq!(
            render(&listing.devices),
            "dev_7k2m9q4x1c8p  macbook  added 2026-11-23T10:00:00Z  (this device)\n\
             dev_a1b2c3d4e5f6  build server  added 2026-11-24T10:00:00Z\n"
        );
    }

    #[test]
    fn the_next_list_is_one_version_on_and_lacks_only_the_device() {
        let account_key = AccountKey::generate();
        let current = list(&account_key, 7);
        let current_signed = current.sign(&account_key.signing_key()).unwrap();
        let gone = DeviceId::parse("dev_a1b2c3d4e5f6").unwrap();

        let next = without(&current, &current_signed, &gone).unwrap();
        assert_eq!(next.version, 8);
        // Section 4: it names the hash of the exact bytes of the list it
        // replaces, so the hub takes it and a device that holds the current
        // list accepts it.
        assert_eq!(next.prev, Some(current_signed.hash()));
        assert!(next.check_follows(7, &current_signed).is_ok());
        assert_eq!(next.devices, [current.devices[0].clone()]);
        assert_eq!(next.handle, current.handle);
        assert_eq!(next.account_pk, current.account_pk);
        assert!(next.issued_at >= current.issued_at);
        // It is a list the account key can sign and anyone can verify.
        let signed = next.sign(&account_key.signing_key()).unwrap();
        assert_eq!(
            signed
                .verify(&handle(), &account_key.verifying_key())
                .unwrap(),
            next
        );

        assert_eq!(
            signed
                .verify_against_held(&handle(), &account_key.verifying_key(), 7, &current_signed)
                .unwrap(),
            next
        );

        let mut last = current.clone();
        last.version = u64::MAX;
        assert!(without(&last, &current_signed, &gone).is_err());
    }

    #[test]
    fn req_04_a_list_of_the_hub_is_verified_before_it_is_used() {
        let account_key = AccountKey::generate();
        let account_pk = account_key.verifying_key();
        let sign = |list: SignedList| list.sign(&account_key.signing_key()).unwrap();
        // The list the hub gives is version 3, and replaces this version 2.
        let before = list(&account_key, 2);
        let before_signed = sign(before.clone());
        let good = before
            .next(
                &before_signed,
                list(&account_key, 3).devices,
                Timestamp::parse("2026-11-24T10:00:00Z").unwrap(),
            )
            .unwrap();
        let signed = sign(good.clone());
        // The lists this device may have seen before: the one the hub's list
        // replaces, this very one, a newer one, another one with this same
        // version, and another one with the version before.
        let older = seen(2, &before_signed);
        let the_same = seen(3, &signed);
        let unrelated = seen(2, &sign(list(&account_key, 2)));
        assert_ne!(
            unrelated.signed, before_signed,
            "its devices have other keys"
        );
        let newer = seen(4, &sign(list(&account_key, 4)));
        let another = seen(3, &sign(list(&account_key, 3)));
        assert_ne!(another.signed, signed, "its devices have other keys");

        for seen in [&older, &the_same] {
            assert_eq!(
                verified(&signed, &handle(), &account_pk, seen).unwrap(),
                good
            );
        }

        let mut shown = String::new();
        let mut refused = |signed: &SignedDeviceList, handle: &Handle, seen: &StoredDeviceList| {
            let failure = verified(signed, handle, &account_pk, seen).unwrap_err();
            shown.push_str(&format!("{failure:?} "));
            failure
        };

        // Older than what this device has seen: a revoked device could be
        // on it again.
        let failure = refused(&signed, &handle(), &newer);
        assert!(failure.message().contains("older"), "{failure:?}");
        // Another list with the version this device has seen: the list from
        // before a revocation, with one device more, signed at that version.
        let failure = refused(&signed, &handle(), &another);
        assert!(
            failure
                .message()
                .contains("another device list than the one this device has seen at version 3"),
            "{failure:?}"
        );
        assert!(failure.message().contains("the hub lied"), "{failure:?}");
        assert!(
            failure.message().contains("Nothing was changed"),
            "{failure:?}"
        );
        // The next version after the one this device has seen, signed by the
        // account key, that names another list than the one it has seen: a
        // branch that a hub, or whoever has the key, made beside the list
        // this device holds.
        let failure = refused(&signed, &handle(), &unrelated);
        assert!(
            failure
                .message()
                .contains("version 3, which does not link to version 2"),
            "{failure:?}"
        );
        assert!(failure.message().contains("the hub lied"), "{failure:?}");
        assert!(
            failure.message().contains("Nothing was changed"),
            "{failure:?}"
        );
        // Signed by another key.
        let other = AccountKey::generate();
        let by_another = list(&other, 3).sign(&other.signing_key()).unwrap();
        let failure = refused(&by_another, &handle(), &older);
        assert_eq!(failure, wrong_key());
        // Not the bytes that were signed.
        let mut changed = signed.clone();
        changed.list.push(b' ');
        let failure = refused(&changed, &handle(), &older);
        assert_eq!(failure, wrong_key());
        // The list of another account.
        let failure = refused(&signed, &Handle::parse("elena").unwrap(), &older);
        assert!(failure.message().contains("cannot be used"), "{failure:?}");

        // No answer repeats anything of the list it refused.
        assert!(!shown.contains("only-the-list-holds"), "{shown}");
        assert!(!shown.contains(&account_pk.to_b64()), "{shown}");
    }

    #[test]
    fn a_refusal_is_told_apart_from_an_answer_that_never_came() {
        let api = |status: u16, code: &str| HubError::Api {
            method: "PUT",
            path: "/v1/accounts/finley/devices".to_owned(),
            status,
            code: code.to_owned(),
            message: "text".to_owned(),
        };
        assert!(outcome_unknown(&HubError::Unreachable {
            method: "PUT",
            path: "/v1/accounts/finley/devices".to_owned(),
            reason: "it did not answer in time".to_owned(),
        }));
        assert!(outcome_unknown(&api(500, codes::INTERNAL)));
        for known in [
            api(409, codes::VERSION_CONFLICT),
            api(401, codes::UNAUTHORIZED),
            api(400, codes::BAD_REQUEST),
        ] {
            assert!(!outcome_unknown(&known), "{known}");
        }

        assert_eq!(hub_failure(api(401, codes::UNAUTHORIZED)), wrong_key());
        assert!(
            publish_failure(api(409, codes::VERSION_CONFLICT))
                .message()
                .contains("Try again")
        );
        assert!(
            publish_failure(api(500, codes::INTERNAL))
                .message()
                .contains("`handoff devices`")
        );
    }

    #[test]
    fn the_refusal_to_revoke_the_own_device_says_what_to_do() {
        assert!(OWN_DEVICE.contains("another device"));
        assert!(OWN_DEVICE.contains("pins"));
        assert!(OWN_DEVICE.contains("removals"));
    }

    #[test]
    fn the_contacts_a_device_had_added_are_named_before_and_after() {
        let handles = |names: &[&str]| -> Vec<Handle> {
            names
                .iter()
                .map(|name| Handle::parse(name).unwrap())
                .collect()
        };
        // Before the question of section 9.
        assert_eq!(KEEP_QUESTION, "Keep these contacts?");
        assert_eq!(
            added_contacts("build server", &handles(&["elena"])),
            "build server had added this contact: elena.\n"
        );
        assert_eq!(
            added_contacts("build server", &handles(&["elena", "mira"])),
            "build server had added these contacts: elena, mira.\n"
        );
        // Afterwards: what was kept, and what was removed.
        assert_eq!(kept_contacts(&[]), "");
        assert_eq!(removed_contacts(&[]), "");
        assert!(kept_contacts(&handles(&["elena"])).contains("is kept: elena."));
        assert_eq!(
            removed_contacts(&handles(&["elena"])),
            "The contact it had added was removed: elena.\n"
        );
        assert_eq!(
            removed_contacts(&handles(&["elena", "mira"])),
            "The contacts it had added were removed: elena, mira.\n"
        );
    }
}
