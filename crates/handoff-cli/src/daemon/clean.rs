//! `handoff clean` (section 9): deletes the folders of messages that are
//! over from `inbox/` and `outbox/`.
//!
//! - In `inbox/`: the folder of every message to this account that is over,
//!   `done`, `declined`, `failed`, `cancelled` or `expired`.
//! - In `outbox/`: the folder of every message this account sent that is
//!   over, or that the daemon gave up (`unsent`).
//!
//! Every other folder stays: that of a message that waits, that is held, or
//! that the daemon still tries to send, and anything in those folders that
//! is not the folder of a message this device knows. Nothing else deletes
//! such a folder by itself, except the copy of a message that returns to
//! `waiting` (section 9, Rules).
//!
//! The notes in `store.db` stay, so `inbox` lists what it listed. For each
//! message whose folder in `inbox/` it deletes, the store notes that `clean`
//! did, so that `show` can say so. That note is written before the folder
//! goes: a folder that could not be deleted is still checked and shown as
//! before.
//!
//! Only the real folder of a message is deleted: the one that lies directly
//! in `inbox/` or `outbox/` under exactly the message's id. A symbolic link
//! in that place is not followed and not deleted, and a link inside the
//! folder is deleted as a link: what it points to stays.

#![warn(missing_docs)]

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use handoff_core::ids::MessageId;
use handoff_core::time::Timestamp;

use crate::daemon::core::Core;
use crate::daemon::protocol::{Cleaned, ErrorCode, IpcError};
use crate::daemon::receive::{blocking, ipc_store};
use crate::daemon::send::{self, Progress};
use crate::store::{Message, Phase};

/// True for a message to this account that is over: closed here, in a
/// final state on the hub, or past its `expires_at` (section 7).
fn received_is_over(message: &Message, now: Timestamp) -> bool {
    message.direction.is_incoming()
        && (message.phase == Phase::Closed
            || message.hub_state.is_final()
            || message.expires_at <= now)
}

/// True for a message this account sent that is over, or that the daemon
/// gave up and never sent (`unsent`).
fn sent_is_over(message: &Message, progress: &Progress, now: Timestamp) -> bool {
    message.direction.is_sent()
        && (matches!(progress, Progress::Unsent { .. })
            || message.hub_state.is_final()
            || message.expires_at <= now)
}

/// Deletes the folders of the messages that are over, under the processing
/// lock of the [`Core`], and says how many it deleted and how many bytes
/// that freed.
pub async fn clean(core: &Core, now: Timestamp) -> Result<Cleaned, IpcError> {
    let _exclusive = core.exclusive().await;
    let (inbox, outbox) = (core.home().inbox_dir(), core.home().outbox_dir());
    let found = {
        let (inbox, outbox) = (inbox.clone(), outbox.clone());
        blocking(move || (message_folders(&inbox), message_folders(&outbox)))
            .await
            .map_err(|_| interrupted())?
    };
    let (in_inbox, in_outbox) = found;

    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    let mut received = Vec::new();
    for id in in_inbox {
        if let Some(message) = tx.message(&id).await.map_err(ipc_store)?
            && received_is_over(&message, now)
        {
            received.push(id);
        }
    }
    let mut sent = Vec::new();
    for id in in_outbox {
        let Some(message) = tx.message(&id).await.map_err(ipc_store)? else {
            continue;
        };
        let entry = tx.outbox_entry(&id).await.map_err(ipc_store)?;
        if sent_is_over(&message, &send::progress_of(entry.as_ref()), now) {
            sent.push(id);
        }
    }
    for id in &received {
        tx.mark_inbox_copy_cleaned(id).await.map_err(ipc_store)?;
    }
    tx.commit().await.map_err(ipc_store)?;

    blocking(move || {
        let mut cleaned = Cleaned::default();
        let doomed = received
            .iter()
            .map(|id| (inbox.as_path(), id))
            .chain(sent.iter().map(|id| (outbox.as_path(), id)));
        for (messages, id) in doomed {
            match remove_message_folder(messages, id) {
                Ok(Some(freed)) => {
                    cleaned.folders += 1;
                    cleaned.bytes = cleaned.bytes.saturating_add(freed);
                }
                Ok(None) => {}
                Err(_) => tracing::warn!(
                    reason = "message_folder_not_removed",
                    "the folder of a message that is over could not be removed"
                ),
            }
        }
        cleaned
    })
    .await
    .map_err(|_| interrupted())
}

fn interrupted() -> IpcError {
    IpcError::new(ErrorCode::Internal, "cleaning the folders was interrupted")
}

/// The ids of the messages that have a folder directly in `messages`: a
/// real folder, not a link, whose name is a message id.
fn message_folders(messages: &Path) -> Vec<MessageId> {
    let Ok(entries) = fs::read_dir(messages) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| MessageId::parse(entry.file_name().to_str()?).ok())
        .collect()
}

/// Removes the folder of message `id` from `messages`, which is `inbox/` or
/// `outbox/`, with everything in it. Returns the bytes of the files it held
/// when a folder was removed, and `None` when there was none.
///
/// Only a real folder is removed, and only the one that lies directly in
/// `messages` under exactly this message's id. A symbolic link in that
/// place is not followed and not removed, and neither is a file. A link
/// inside the folder is removed as a link: what it points to is left alone.
pub(crate) fn remove_message_folder(messages: &Path, id: &MessageId) -> io::Result<Option<u64>> {
    let folder = messages.join(id.as_str());
    let is_the_messages_folder =
        folder.parent() == Some(messages) && folder.file_name() == Some(OsStr::new(id.as_str()));
    if !is_the_messages_folder {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not the folder of a message",
        ));
    }
    match fs::symlink_metadata(&folder) {
        Ok(found) if found.is_dir() => {
            let freed = bytes_in(&folder);
            // `remove_dir_all` follows no link: it removes links as links.
            fs::remove_dir_all(&folder).map(|()| Some(freed))
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The bytes of the regular files in a folder and the folders in it. No
/// link is followed.
fn bytes_in(folder: &Path) -> u64 {
    let mut total = 0u64;
    let mut pending: Vec<PathBuf> = vec![folder.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> MessageId {
        MessageId::parse(&format!("msg_01JDK5Z8Q4T7W9X2R6M3N0{n:04}")).unwrap()
    }

    #[test]
    fn a_folder_is_removed_whole_with_the_bytes_of_its_files_and_nothing_else_is() {
        let dir = tempfile::tempdir().unwrap();
        let messages = dir.path().join("inbox");
        let folder = messages.join(id(1).as_str());
        fs::create_dir_all(folder.join("files")).unwrap();
        fs::write(folder.join("message.md"), b"12345").unwrap();
        fs::write(folder.join("files").join("data.bin"), vec![0u8; 1000]).unwrap();
        let beside = messages.join(id(2).as_str());
        fs::create_dir_all(&beside).unwrap();
        fs::write(beside.join("message.md"), b"kept").unwrap();

        assert_eq!(
            remove_message_folder(&messages, &id(1)).unwrap(),
            Some(1005)
        );
        assert!(!folder.exists());
        assert_eq!(fs::read(beside.join("message.md")).unwrap(), b"kept");
        // Nothing is there any more.
        assert_eq!(remove_message_folder(&messages, &id(1)).unwrap(), None);
        assert_eq!(message_folders(&messages), [id(2)]);
    }

    #[cfg(unix)]
    #[test]
    fn no_link_is_followed_out_of_a_messages_folder() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let messages = dir.path().join("outbox");
        fs::create_dir_all(&messages).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("precious.txt"), b"keep me").unwrap();

        // The message's place is a link to a folder: it is not removed, and
        // it is not a message's folder.
        symlink(&elsewhere, messages.join(id(1).as_str())).unwrap();
        assert_eq!(remove_message_folder(&messages, &id(1)).unwrap(), None);
        assert!(messages.join(id(1).as_str()).exists());
        assert_eq!(message_folders(&messages), Vec::<MessageId>::new());

        // A link inside the folder goes as a link, and does not count.
        let folder = messages.join(id(2).as_str());
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("message.md"), b"123").unwrap();
        symlink(&elsewhere, folder.join("files")).unwrap();
        assert_eq!(remove_message_folder(&messages, &id(2)).unwrap(), Some(3));
        assert!(!folder.exists());
        assert_eq!(
            fs::read(elsewhere.join("precious.txt")).unwrap(),
            b"keep me"
        );

        // A name that is not a message id is no message's folder.
        fs::create_dir_all(messages.join("notes")).unwrap();
        assert_eq!(message_folders(&messages), Vec::<MessageId>::new());
    }
}
