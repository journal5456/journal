//! Copies of journals that go with an answer (SPEC §4.4), for when nobody
//! who has them is online. Each is an export (SPEC §13.7), in the folder
//! next to the answer.

use std::path::Path;

use journal_core::Id;
use journal_store::JournalStore;

use crate::error::DaemonError;
use crate::export::{export_store, read_export};
use crate::hex::digest_hex;
use crate::home::{Home, make_private_dir};
use crate::linking::fetch::change_list;
use crate::links::parent_of;
use crate::offline::{start_store, take_identities};

/// Save a copy of this journal in `copies`. False for a fork or a new
/// volume: an export leaves out the older journal it builds on, so the
/// other computer must get it from a peer.
pub fn save_copy(home: &Home, store: &JournalStore, copies: &Path) -> Result<bool, DaemonError> {
    if parent_of(store).is_some() {
        return Ok(false);
    }
    make_private_dir(copies)?;
    export_store(home, store, &copies.join(digest_hex(&store.id())))?;
    Ok(true)
}

/// Note which waiting journals have a copy in this folder, so they can
/// start from it.
pub fn note_copies(home: &Home, copies: &Path) -> Result<(), DaemonError> {
    change_list(home, |all| {
        for item in all {
            let Some(id) = item.journal() else {
                continue;
            };
            let copy = copies.join(digest_hex(&id));
            if copy.is_dir() {
                item.copy = Some(copy);
            }
        }
    })
}

/// Start a journal here from its copy. The copy is checked like anything
/// from a stranger.
pub(crate) fn start_from_copy(home: &Home, journal: &Id, copy: &Path) -> Result<(), DaemonError> {
    let export = read_export(copy, Some(*journal))?;
    take_identities(home, &export)?;
    start_store(home, &export)?;
    Ok(())
}
