//! Holding a device list the hub gave against the one this device holds
//! (section 4, Device list).
//!
//! A client that holds a list of an account accepts a later version only at
//! the end of an unbroken chain from the list it holds. It fetches every
//! version in between. Each must verify, carry the next version number, and
//! name in `prev` the hash of the one before. A list that does not link to
//! the one it holds is refused, and the client keeps the list it has.
//!
//! A client that holds no list of an account has nothing to link to, and
//! takes the list the hub gives it when the signature verifies.
//!
//! The rules themselves are in `handoff_core::devicelist`. What is here is
//! the asking: which versions to fetch, in which order, and what an answer
//! of the hub means for the chain. The daemon, `init` and `devices revoke`
//! all hold a list against the held one through this module, each with its
//! own way to ask the hub: a device signs the daemon's requests, and the
//! account key signs those of the two commands.

#![warn(missing_docs)]

use std::future::Future;

use handoff_core::Error as CoreError;
use handoff_core::devicelist::{Chain, DeviceList, SignedDeviceList};
use handoff_core::ids::Handle;
use handoff_core::keys::VerifyingKey;

use crate::hub::{HubError, HubResult, codes};
use crate::store::StoredDeviceList;

/// Why a list the hub gave did not pass.
#[derive(Debug)]
pub enum Refusal {
    /// The list, or one of the versions between it and the held one, breaks
    /// a rule of section 4. [`CoreError::NotLinked`] is the chain that does
    /// not hold.
    List(CoreError),
    /// A version in between could not be asked for: the hub could not be
    /// reached, or refused in another way than by saying that the account
    /// never had that version. Nothing is known about the chain, and the
    /// client keeps the list it has.
    Hub(HubError),
}

impl From<CoreError> for Refusal {
    fn from(error: CoreError) -> Self {
        Self::List(error)
    }
}

/// What can be said of a list from the hub without asking the hub again.
#[derive(Debug)]
pub enum Judged<'held> {
    /// The list passed: the device holds none, or it is the held list
    /// itself, or it is the next version and names the held one.
    Accepted(DeviceList),
    /// The list verifies and is more than one version ahead of this held
    /// list. It is accepted only if the versions in between link the two:
    /// [`walk`] fetches them.
    Ahead(&'held StoredDeviceList),
}

/// Judges a list the hub gave for `handle`, as far as that needs no further
/// request.
///
/// The signature is verified over the exact bytes against `account_pk`
/// before any field of the list is used (section 11, requirement 3).
/// `held` is the list this device holds for the account, `None` when it
/// holds none.
pub fn judge<'held>(
    fetched: &SignedDeviceList,
    handle: &Handle,
    account_pk: &VerifyingKey,
    held: Option<&'held StoredDeviceList>,
) -> Result<Judged<'held>, CoreError> {
    let Some(held) = held else {
        // Nothing to link to: what the account key signed is taken.
        return fetched
            .verify_not_rolled_back(handle, account_pk, 0)
            .map(Judged::Accepted);
    };
    let list = fetched.verify(handle, account_pk)?;
    let ahead = list
        .version
        .checked_sub(held.highest_version)
        .is_some_and(|by| by > 1);
    if ahead {
        return Ok(Judged::Ahead(held));
    }
    // Older, the same version, or the very next one: the held list decides.
    fetched
        .verify_against_held(handle, account_pk, held.highest_version, &held.signed)
        .map(Judged::Accepted)
}

/// Walks the chain from the held list to `fetched`, which [`judge`] found
/// more than one version ahead of it.
///
/// `version` asks the hub for one version of the account's list. It is
/// called for each version between the two, in order, and each answer is
/// verified before the next is asked for: the walk stops at the first list
/// that does not link, and keeps none of them.
///
/// A version in between that the hub says the account never had
/// (`not_found`) is a chain that cannot be shown, and so a list that does
/// not link: [`CoreError::NotLinked`].
///
/// Besides the list it returns the versions in between, each as it was
/// signed and as verifying it gave, in order. They link the held list to
/// `fetched`, and a device keeps those of its own account (section 4).
pub async fn walk<F, Fut>(
    fetched: &SignedDeviceList,
    handle: &Handle,
    account_pk: &VerifyingKey,
    held: &StoredDeviceList,
    mut version: F,
) -> Result<(DeviceList, Vec<(SignedDeviceList, DeviceList)>), Refusal>
where
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = HubResult<SignedDeviceList>>,
{
    // Verified again here, so that this function trusts no caller for it.
    let last = fetched.verify(handle, account_pk)?;
    let mut chain = Chain::from_held(handle, account_pk, held.highest_version, &held.signed);
    let mut walked = Vec::new();
    while let Some(next) = chain.version().checked_add(1) {
        if next >= last.version {
            break;
        }
        let between = match version(next).await {
            Ok(between) => between,
            Err(error) if error.is_code(codes::NOT_FOUND) => {
                return Err(Refusal::List(CoreError::NotLinked {
                    held: held.highest_version,
                    got: last.version,
                }));
            }
            Err(error) => return Err(Refusal::Hub(error)),
        };
        let list = chain.step(&between)?;
        walked.push((between, list));
    }
    Ok((chain.step(fetched)?, walked))
}

/// [`judge`] and, when the list is ahead, [`walk`]: everything section 4
/// asks of a list the hub gave, for a caller that holds nothing open while
/// the hub is asked.
pub async fn verify<F, Fut>(
    fetched: &SignedDeviceList,
    handle: &Handle,
    account_pk: &VerifyingKey,
    held: Option<&StoredDeviceList>,
    version: F,
) -> Result<DeviceList, Refusal>
where
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = HubResult<SignedDeviceList>>,
{
    match judge(fetched, handle, account_pk, held)? {
        Judged::Accepted(list) => Ok(list),
        Judged::Ahead(held) => walk(fetched, handle, account_pk, held, version)
            .await
            .map(|(list, _)| list),
    }
}
