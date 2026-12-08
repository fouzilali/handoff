//! The notices kept in `state/` (section 9, Rules; section 10, Notices).
//!
//! Before a message is accepted, a device keeps only its id, sender, subject
//! and sizes in `state/` (section 9). The daemon keeps one small file there
//! for each message that waits to be accepted on this device, so that
//! `handoff notify` can tell an agent what waits without touching the
//! network (section 10).
//!
//! # The files
//!
//! `state/notices/<message id>.json`, mode 0600, written atomically. Each
//! holds one JSON object and a line feed:
//!
//! ```json
//! {"id":"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV","from":"finley@hub.example","subject":"Point api at the new load balancer","files":1,"bytes":2048,"created":"2026-11-23T10:15:00Z","not_for":null,"not_for_named":null,"only_for":null}
//! ```
//!
//! | Member | Meaning |
//! | --- | --- |
//! | `id` | The message id. |
//! | `from` | The sender's address. For a message to the own account, the own address. |
//! | `subject` | The subject as the header has it. It was written by the sender: a reader shows it only through `framing::notice_subject`. |
//! | `files` | How many files the message carries. |
//! | `bytes` | Their total size in bytes. |
//! | `created` | When the message was written, as `YYYY-MM-DDTHH:MM:SSZ`. |
//! | `not_for` | The session that sent a message to the own account, which is not offered its own message (section 7, "Own sessions"). `null` otherwise. |
//! | `not_for_named` | The named session (`sid_...`) that sent a message to the own account on this device, so `handoff notify` delivers to distinct named sessions while suppressing the sender. `null` otherwise. |
//! | `only_for` | The named session id a message with `to_session` (or cross-account local return routing) names: it is offered only to sessions of that named session (section 7, Targets). `null` otherwise. |
//! | `approved_where_sent` | `true` for a message a person of this account approved where it was sent, for this device, while that approval stands (section 7, "Approved where it was sent"). It is what this device recorded itself, never the header of a message. Left out otherwise. |
//!
//! Nothing else of a message is in `state/`: no body, no file name, no hash.
//!
//! A message whose `to_device` is another device has no file here: this
//! device offers it to none of its sessions (section 9, Rules). So every
//! notice in the folder is for this device.
//!
//! # Derived from the store
//!
//! The files are not a second source of truth. `Notices::sync` makes the
//! folder equal to what the store says: it writes the file of every message
//! that waits and has none, and deletes every file no waiting message
//! stands behind. It runs when the daemon starts and after every change to
//! a message. A daemon that stops between a commit of the store and the
//! write of a file therefore repairs the folder the next time it runs.
//!
//! A message waits when it is incoming or to the own account, pending on
//! this device, `waiting` on the hub and not expired (section 7). One that
//! this device sent to its own account waits only once the hub has it
//! (`waiting`). Of the messages that wait, those that are offered on this
//! device have a notice ([`offered_here`]).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use handoff_core::ids::{Address, DeviceId, MessageId, SessionId};
use handoff_core::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::daemon::accept;
use crate::daemon::core::Core;
use crate::daemon::targets;
use crate::hub::unix_now;
use crate::paths::{Home, create_private_dir, write_private};
use crate::store::{Direction, Message, StoreError, Tx};

/// What one file in `state/notices/` holds. See the module's documentation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticeFile {
    /// The message id.
    pub id: MessageId,
    /// The sender's address.
    pub from: Address,
    /// The subject as the header has it. Show it only through
    /// `framing::notice_subject`.
    pub subject: String,
    /// How many files the message carries.
    pub files: usize,
    /// Their total size in bytes.
    pub bytes: u64,
    /// When the message was written.
    pub created: Timestamp,
    /// The session that sent the message, for one to the own account.
    pub not_for: Option<SessionId>,
    /// The named session (`sid_...`) that sent the message, for one to the
    /// own account on this device, or `null`. Enables `handoff notify` to
    /// deliver notices between distinct named sessions on the same device
    /// while suppressing the sending named session itself.
    #[serde(default)]
    pub not_for_named: Option<String>,
    /// The named session id the message targets (`to_session` or local
    /// cross-account return routing): only sessions of that named session are
    /// offered it (section 7, Targets).
    #[serde(default)]
    pub only_for: Option<String>,
    /// True for a message a person of this account approved where it was
    /// sent, for this device, while this device's own record of that
    /// approval stands (section 7, "Approved where it was sent"). The member
    /// is written only when it is true, and a file without it says that the
    /// message needs an approval here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved_where_sent: bool,
}

impl NoticeFile {
    /// The notice of a message that waits.
    pub fn of(message: &Message) -> Self {
        Self {
            id: message.id.clone(),
            from: message.peer.clone(),
            subject: message.subject.clone(),
            files: message.attachment_sizes.len(),
            bytes: message
                .attachment_sizes
                .iter()
                .fold(0u64, |total, size| total.saturating_add(*size)),
            created: message.created_at,
            not_for: message.sent_by_session.clone(),
            not_for_named: message
                .sent_by_session
                .as_ref()
                .and_then(|_| message.from_session.clone()),
            only_for: message.offered_session().map(str::to_owned),
            approved_where_sent: false,
        }
    }

    /// [`NoticeFile::of`], which also says whether the device recorded the
    /// message as approved where it was sent
    /// (`accept::approved_where_sent_among`).
    pub fn marked(message: &Message, approved_where_sent: bool) -> Self {
        Self {
            approved_where_sent,
            ..Self::of(message)
        }
    }

    /// The name of the file: the message id and `.json`.
    fn file_name(&self) -> OsString {
        OsString::from(format!("{}.json", self.id))
    }

    /// The bytes of the file: one JSON object and a line feed.
    fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(self).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }
}

/// The messages that wait to be accepted at `now`, as far as this device
/// knows: what the notices, the pushes, `inbox` and `status` all start
/// from.
///
/// Not all of them are offered on this device: a message may name another
/// device as its target (section 7, Targets). [`offered_here`] leaves those
/// out, and a session is shown still fewer (`views::inbox`). A person at the
/// terminal is shown all of them.
///
/// It is what the store lists as waiting, less the messages this device
/// sent to its own account that are still in its outbox. Such a message is
/// in the store from the moment it is composed, and the hub does not have
/// it yet, so nobody could claim it (section 7, "Own sessions").
///
/// A message to the own account is listed for the session that sent it too.
/// The caller leaves that session out: [`Message::sent_by_session`].
pub(crate) async fn waiting(tx: &mut Tx, now: Timestamp) -> Result<Vec<Message>, StoreError> {
    let mut waiting = Vec::new();
    for message in tx.messages_waiting(now).await? {
        // Only a message of this account can be in the outbox.
        let on_the_hub =
            message.direction != Direction::Own || tx.outbox_entry(&message.id).await?.is_none();
        if on_the_hub {
            waiting.push(message);
        }
    }
    Ok(waiting)
}

/// The messages of `waiting` that this device offers to its sessions: those
/// that name no device, or this one (section 7, Targets). Each of them has a
/// notice, and no other message has one (section 9, Rules: "A device writes
/// no notice for a message whose `to_device` is another device").
pub(crate) fn offered_here(waiting: Vec<Message>, this_device: &DeviceId) -> Vec<Message> {
    waiting
        .into_iter()
        .filter(|message| targets::is_offered_here(message, this_device))
        .collect()
}

/// `state/notices/`: the folder of the notices.
pub fn notices_dir(home: &Home) -> PathBuf {
    home.state_dir().join("notices")
}

/// Reads every notice in `state/notices/`, ordered by message id. A folder
/// that is not there holds none. What is not a notice file is passed over:
/// the daemon removes it the next time it runs.
pub fn read_all(home: &Home) -> io::Result<Vec<NoticeFile>> {
    let entries = match fs::read_dir(notices_dir(home)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut notices = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(bytes) = fs::read(entry.path()) else {
            continue;
        };
        if let Ok(notice) = serde_json::from_slice::<NoticeFile>(&bytes)
            && notice.file_name() == entry.file_name()
        {
            notices.push(notice);
        }
    }
    notices.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(notices)
}

/// The messages that wait, as [`Notices::refresh`] read them from the store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Waiting {
    /// The ids of the messages that wait, also those that are for another
    /// device.
    pub(crate) ids: BTreeSet<MessageId>,
    /// The ids of those among them that this device recorded as approved
    /// where they were sent (section 7, "Approved where it was sent").
    pub(crate) approved_where_sent: BTreeSet<MessageId>,
}

/// Keeps `state/notices/` equal to what the store says.
#[derive(Default)]
pub(crate) struct Notices {
    /// One run at a time. A run that starts after a change was committed
    /// sees that change, and the last run to finish is the last to have
    /// started, so the folder ends up as the newest state of the store.
    gate: tokio::sync::Mutex<()>,
}

impl Notices {
    /// Makes `state/notices/` equal to what the store says: creates the
    /// missing files, rewrites the ones that hold something else, and
    /// deletes everything no waiting message stands behind.
    ///
    /// Returns the ids of the messages that wait, as read from the store,
    /// also those that are for another device and have no file, the ids of
    /// those among them that the device recorded as approved where they
    /// were sent, and whether the folder could be made equal to what it
    /// should hold.
    async fn sync(&self, core: &Core) -> Result<(Waiting, io::Result<()>), StoreError> {
        let _gate = self.gate.lock().await;
        let now = Timestamp::from_unix(unix_now()).map_err(|_| StoreError::OutOfRange {
            what: "the current time",
        })?;
        let (waiting, approved_where_sent) = {
            let mut tx = core.store().begin().await?;
            let waiting = waiting(&mut tx, now).await?;
            // Section 7, "Approved where it was sent": the mark of a notice
            // comes from the device's own record, read with the messages.
            let approved =
                accept::approved_where_sent_among(&mut tx, &waiting, core.device_id()).await?;
            (waiting, approved)
        };
        // Section 9, Rules: no notice for a message whose `to_device` is
        // another device.
        let wanted: BTreeMap<OsString, Vec<u8>> = waiting
            .iter()
            .filter(|message| targets::is_offered_here(message, core.device_id()))
            .map(|message| NoticeFile::marked(message, approved_where_sent.contains(&message.id)))
            .map(|notice| (notice.file_name(), notice.to_bytes()))
            .collect();
        let written = make_equal(&notices_dir(core.home()), &wanted);
        let waiting = Waiting {
            ids: waiting.into_iter().map(|message| message.id).collect(),
            approved_where_sent,
        };
        Ok((waiting, written))
    }

    /// [`Notices::sync`] for a caller that goes on whatever comes of it. A
    /// failure is logged by its reason code, and the next run repairs what
    /// this one left.
    ///
    /// Returns the messages that wait, when the store could be read.
    pub(crate) async fn refresh(&self, core: &Core) -> Option<Waiting> {
        match self.sync(core).await {
            Ok((waiting, written)) => {
                if written.is_err() {
                    tracing::warn!(
                        reason = "notice_not_written",
                        "the notices were not updated"
                    );
                }
                Some(waiting)
            }
            Err(_) => {
                tracing::warn!(reason = "store_failed", "the notices were not updated");
                None
            }
        }
    }
}

/// Makes a folder hold exactly the files of `wanted`, each with its bytes.
fn make_equal(folder: &Path, wanted: &BTreeMap<OsString, Vec<u8>>) -> io::Result<()> {
    create_private_dir(folder)?;
    let mut in_place = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let kind = entry.file_type()?;
        match wanted.get(&name) {
            // A link is not followed: only a plain file is ever a notice.
            Some(bytes) if kind.is_file() => {
                if fs::read(entry.path()).is_ok_and(|held| held == *bytes) {
                    in_place.push(name);
                }
                // A file that holds something else is replaced below, in
                // one rename.
            }
            _ if kind.is_dir() => fs::remove_dir_all(entry.path())?,
            _ => fs::remove_file(entry.path())?,
        }
    }
    for (name, bytes) in wanted {
        if !in_place.contains(name) {
            write_private(&folder.join(name), bytes)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::names_in;

    fn wanted(files: &[(&str, &str)]) -> BTreeMap<OsString, Vec<u8>> {
        files
            .iter()
            .map(|(name, content)| (OsString::from(name), content.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn the_folder_is_made_and_the_missing_files_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("state").join("notices");

        make_equal(
            &folder,
            &wanted(&[("a.json", "one\n"), ("b.json", "two\n")]),
        )
        .unwrap();

        assert_eq!(names_in(&folder), ["a.json", "b.json"]);
        assert_eq!(fs::read(folder.join("a.json")).unwrap(), b"one\n");
        assert_eq!(fs::read(folder.join("b.json")).unwrap(), b"two\n");
    }

    #[test]
    fn what_no_message_stands_behind_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("notices");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("stale.json"), b"stale").unwrap();
        fs::write(folder.join(".tmp-0123456789abcdef0123456789abcdef"), b"x").unwrap();
        fs::write(folder.join("kept.json"), b"kept\n").unwrap();
        fs::create_dir(folder.join("a-folder")).unwrap();
        fs::write(folder.join("a-folder").join("inside"), b"x").unwrap();

        make_equal(&folder, &wanted(&[("kept.json", "kept\n")])).unwrap();

        assert_eq!(names_in(&folder), ["kept.json"]);
        assert_eq!(fs::read(folder.join("kept.json")).unwrap(), b"kept\n");

        make_equal(&folder, &wanted(&[])).unwrap();
        assert!(names_in(&folder).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_right_is_left_as_it_is_and_one_that_is_wrong_is_replaced() {
        use crate::paths::testing::{inode_of, mode_of};

        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("notices");
        make_equal(
            &folder,
            &wanted(&[("a.json", "right\n"), ("b.json", "right\n")]),
        )
        .unwrap();
        let a_before = inode_of(&folder.join("a.json"));
        fs::write(folder.join("b.json"), b"changed by someone").unwrap();

        make_equal(
            &folder,
            &wanted(&[("a.json", "right\n"), ("b.json", "right\n")]),
        )
        .unwrap();

        assert_eq!(
            inode_of(&folder.join("a.json")),
            a_before,
            "not written again"
        );
        assert_eq!(fs::read(folder.join("b.json")).unwrap(), b"right\n");
        assert_eq!(mode_of(&folder.join("a.json")), 0o600);
        assert_eq!(mode_of(&folder.join("b.json")), 0o600);
        assert_eq!(mode_of(&folder), 0o700);
        assert_eq!(names_in(&folder), ["a.json", "b.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_where_a_notice_should_be_is_replaced_and_never_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("notices");
        fs::create_dir(&folder).unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, b"right\n").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("a.json")).unwrap();
        let stray_target = dir.path().join("stray-target");
        fs::create_dir(&stray_target).unwrap();
        fs::write(stray_target.join("kept"), b"kept").unwrap();
        std::os::unix::fs::symlink(&stray_target, folder.join("a-link")).unwrap();

        make_equal(&folder, &wanted(&[("a.json", "right\n")])).unwrap();

        let metadata = fs::symlink_metadata(folder.join("a.json")).unwrap();
        assert!(metadata.file_type().is_file(), "a file of its own now");
        assert_eq!(fs::read(&outside).unwrap(), b"right\n");
        assert_eq!(names_in(&folder), ["a.json"]);
        // Only the link went: what it led to is untouched.
        assert_eq!(fs::read(stray_target.join("kept")).unwrap(), b"kept");
    }

    #[test]
    fn a_notice_file_is_one_json_object_with_exactly_the_documented_members() {
        let notice = NoticeFile {
            id: MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap(),
            from: Address::parse("finley@hub.example").unwrap(),
            subject: "Point api at the new load balancer".to_owned(),
            files: 1,
            bytes: 2048,
            created: Timestamp::parse("2026-11-23T10:15:00Z").unwrap(),
            not_for: None,
            not_for_named: None,
            only_for: None,
            approved_where_sent: false,
        };
        assert_eq!(
            String::from_utf8(notice.to_bytes()).unwrap(),
            "{\"id\":\"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV\",\"from\":\"finley@hub.example\",\
             \"subject\":\"Point api at the new load balancer\",\"files\":1,\"bytes\":2048,\
             \"created\":\"2026-11-23T10:15:00Z\",\"not_for\":null,\"not_for_named\":null,\
             \"only_for\":null}\n"
        );
        assert_eq!(
            notice.file_name(),
            OsString::from("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV.json")
        );

        let own = NoticeFile {
            not_for: Some(SessionId::parse("ses_7k2m9q4x1c8p").unwrap()),
            not_for_named: Some("sid_api000000000".to_owned()),
            ..notice.clone()
        };
        let text = String::from_utf8(own.to_bytes()).unwrap();
        assert!(
            text.ends_with(
                ",\"not_for\":\"ses_7k2m9q4x1c8p\",\"not_for_named\":\"sid_api000000000\",\"only_for\":null}\n"
            ),
            "{text}"
        );
        assert_eq!(
            serde_json::from_slice::<NoticeFile>(&own.to_bytes()).unwrap(),
            own
        );

        // Section 7, "Approved where it was sent": the member is written
        // for a message the device recorded as approved so, as `true`, last,
        // and is not in the file of any other message.
        let approved = NoticeFile {
            approved_where_sent: true,
            ..notice.clone()
        };
        let text = String::from_utf8(approved.to_bytes()).unwrap();
        assert!(
            text.ends_with(",\"only_for\":null,\"approved_where_sent\":true}\n"),
            "{text}"
        );
        assert_eq!(
            serde_json::from_slice::<NoticeFile>(&approved.to_bytes()).unwrap(),
            approved
        );
        assert!(
            !String::from_utf8(notice.to_bytes())
                .unwrap()
                .contains("approved_where_sent")
        );

        // Section 9, Rules: `only_for` is the label a message with
        // `to_session` names.
        let for_a_session = NoticeFile {
            only_for: Some("macbook/api".to_owned()),
            ..notice.clone()
        };
        let text = String::from_utf8(for_a_session.to_bytes()).unwrap();
        assert!(
            text.ends_with(
                ",\"not_for\":null,\"not_for_named\":null,\"only_for\":\"macbook/api\"}\n"
            ),
            "{text}"
        );
        assert_eq!(
            serde_json::from_slice::<NoticeFile>(&for_a_session.to_bytes()).unwrap(),
            for_a_session
        );
        // A file an earlier daemon wrote has no such member, and names none.
        let earlier = "{\"id\":\"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV\",\"from\":\"finley@hub.example\",\
             \"subject\":\"Point api at the new load balancer\",\"files\":1,\"bytes\":2048,\
             \"created\":\"2026-11-23T10:15:00Z\",\"not_for\":null}\n";
        assert_eq!(serde_json::from_str::<NoticeFile>(earlier).unwrap(), notice);
    }

    /// Section 9, Rules: a notice carries the label of `to_session` as
    /// `only_for`, and "A device writes no notice for a message whose
    /// `to_device` is another device".
    #[test]
    fn a_notice_is_for_the_label_a_message_names_and_only_on_the_device_it_names() {
        use crate::store::Direction;
        use crate::store::testing::{Party, message};

        let (sender, me) = (Party::new("elena"), Party::new("finley"));
        let here = me.device_id.clone();
        let elsewhere = DeviceId::parse("dev_elsewhere000").unwrap();
        let at = "2026-11-23T10:15:00Z";
        let plain = message(&sender, &me, Direction::Incoming, 1, at);
        let mut for_here = message(&sender, &me, Direction::Incoming, 2, at);
        for_here.to_device = Some(here.clone());
        let mut for_a_session = message(&sender, &me, Direction::Incoming, 3, at);
        for_a_session.to_device = Some(here.clone());
        for_a_session.to_session = Some("macbook/api".to_owned());
        let mut for_elsewhere = message(&sender, &me, Direction::Incoming, 4, at);
        for_elsewhere.to_device = Some(elsewhere);
        for_elsewhere.to_session = Some("server/api".to_owned());

        assert_eq!(NoticeFile::of(&plain).only_for, None);
        assert_eq!(NoticeFile::of(&for_here).only_for, None);
        assert_eq!(
            NoticeFile::of(&for_a_session).only_for.as_deref(),
            Some("macbook/api")
        );

        let waiting = vec![
            plain.clone(),
            for_here.clone(),
            for_a_session.clone(),
            for_elsewhere,
        ];
        let offered: Vec<MessageId> = offered_here(waiting, &here)
            .into_iter()
            .map(|message| message.id)
            .collect();
        assert_eq!(offered, [plain.id, for_here.id, for_a_session.id]);
    }

    #[test]
    fn reading_the_notices_passes_over_what_is_not_one() {
        let dir = tempfile::tempdir().unwrap();
        let home = crate::paths::testing::home_in(dir.path());
        assert!(read_all(&home).unwrap().is_empty(), "no folder, no notices");

        let notice = |id: &str| NoticeFile {
            id: MessageId::parse(id).unwrap(),
            from: Address::parse("finley@hub.example").unwrap(),
            subject: "s".to_owned(),
            files: 0,
            bytes: 0,
            created: Timestamp::parse("2026-11-23T10:15:00Z").unwrap(),
            not_for: None,
            not_for_named: None,
            only_for: None,
            approved_where_sent: false,
        };
        let first = notice("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV");
        let second = notice("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CW");
        let folder = notices_dir(&home);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(second.file_name()), second.to_bytes()).unwrap();
        fs::write(folder.join(first.file_name()), first.to_bytes()).unwrap();
        fs::write(folder.join("not-json.json"), b"{").unwrap();
        // A notice under the name of another message is not one.
        fs::write(
            folder.join("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CX.json"),
            first.to_bytes(),
        )
        .unwrap();

        assert_eq!(read_all(&home).unwrap(), [first, second]);
    }
}
