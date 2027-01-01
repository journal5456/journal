//! Fetching the journals an answer named, as the member you already are
//! (SPEC §4.4). They wait in `link/waiting.json` until some peer answers.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use journal_core::Id;
use journal_store::{IdentityStore, JournalStore};
use journal_sync::join::JoinLogin;
use journal_sync::peers::KnownPeers;
use journal_sync::session::Me;
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;
use crate::follow::is_followed;
use crate::home::Home;
use crate::journals::folder_for;
use crate::known_peers;
use crate::linking::copies::start_from_copy;
use crate::linking::files::{AnswerJournal, bad};
use crate::links::{Link, read_link};
use crate::me;
use crate::net_join::{FirstSync, fetch_from_any, first_sync, peers_to_try, start_copy};
use crate::node::{Dialer, PeerAddr};
use crate::peer::Via;
use crate::web_import::become_member;

const FILE: &str = "waiting.json";
const TEMP_FILE: &str = "waiting.json.new";

/// One change to the list at a time: a fetch may end just as you open
/// another answer.
static LIST: Mutex<()> = Mutex::new(());

/// A journal still to fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub(crate) branch: u32,
    link: String,
    pub name: String,
    /// A copy that came with the answer, tried before any peer.
    #[serde(default)]
    pub(crate) copy: Option<PathBuf>,
}

impl Waiting {
    pub fn journal(&self) -> Option<Id> {
        read_link(&self.link).ok().map(|link| link.journal)
    }
}

/// What an answer's journals changed here.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Taken {
    /// How many are newly waiting to be fetched.
    pub waiting: usize,
    /// Ones we only followed: we are a member there now, so a server that
    /// has one open must open it again.
    pub joined: Vec<Id>,
}

/// The journals still to fetch.
pub fn waiting(home: &Home) -> Result<Vec<Waiting>, DaemonError> {
    let text = match fs::read_to_string(home.link_dir().join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    serde_json::from_str(&text)
        .map_err(|_| bad("the list of journals to fetch is damaged; open the answer again"))
}

/// Put journals we don't have yet on the list, and become a member of ones
/// we only follow. A damaged list is replaced: the answer says it all again.
pub(crate) fn take_journals(home: &Home, journals: &[AnswerJournal]) -> Result<Taken, DaemonError> {
    let _one = LIST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = waiting(home).unwrap_or_default();
    let mut taken = Taken::default();
    for journal in journals {
        let id = read_link(&journal.link)?.journal;
        match have(home, &id) {
            Have::Whole => continue,
            Have::Followed => {
                become_member(home, &id, journal.branch)?;
                taken.joined.push(id);
                continue;
            }
            Have::Nothing | Have::Half => {}
        }
        let item = Waiting {
            branch: journal.branch,
            link: journal.link.clone(),
            name: journal.name.clone(),
            copy: None,
        };
        // A newer answer may name better peers.
        match all.iter_mut().find(|w| w.journal() == Some(id)) {
            Some(old) => *old = item,
            None => {
                all.push(item);
                taken.waiting += 1;
            }
        }
    }
    save(home, &all)?;
    Ok(taken)
}

/// How much of a journal is in its folder here.
enum Have {
    Nothing,
    /// A fetch stopped halfway. `me` is written last, so without it
    /// nothing can have opened or used the folder.
    Half,
    Followed,
    Whole,
}

fn have(home: &Home, journal: &Id) -> Have {
    let folder = folder_for(home, journal);
    if is_followed(home, journal) {
        Have::Followed
    } else if folder.join("me").exists() {
        Have::Whole
    } else if folder.exists() {
        Have::Half
    } else {
        Have::Nothing
    }
}

/// Fetch one waiting journal from its link's peers and `via`. On success
/// it is off the list and ready to open. On failure it stays on.
pub async fn fetch_waiting(
    home: &Home,
    item: &Waiting,
    via: Option<Via>,
    dialer: &Dialer,
) -> Result<(), DaemonError> {
    let link = read_link(&item.link)?;
    if needs_start(home, item, &link.journal)? {
        let fetched = fetch(home, item, &link, via, dialer).await;
        nothing_half_done(home, &link.journal, fetched)?;
    }
    off_the_list(home, &link.journal)
}

/// Start a waiting journal from the copy that came with its answer. False
/// if none came. On failure a peer may still have it.
pub fn take_copy(home: &Home, item: &Waiting) -> Result<bool, DaemonError> {
    let Some(copy) = &item.copy else {
        return Ok(false);
    };
    let link = read_link(&item.link)?;
    if needs_start(home, item, &link.journal)? {
        let started = start_from_copy(home, &link.journal, copy)
            .and_then(|()| finish_folder(home, item, &link, None));
        nothing_half_done(home, &link.journal, started)?;
    }
    off_the_list(home, &link.journal)?;
    Ok(true)
}

/// Do we still have to start this journal? Clears away a half one, and
/// becomes a member of one we only follow.
fn needs_start(home: &Home, item: &Waiting, journal: &Id) -> Result<bool, DaemonError> {
    match have(home, journal) {
        Have::Whole => return Ok(false),
        Have::Followed => {
            become_member(home, journal, item.branch)?;
            return Ok(false);
        }
        Have::Half => fs::remove_dir_all(folder_for(home, journal))?,
        Have::Nothing => {}
    }
    Ok(true)
}

/// If it failed, leave no folder behind, so trying again starts clean.
fn nothing_half_done(
    home: &Home,
    journal: &Id,
    result: Result<(), DaemonError>,
) -> Result<(), DaemonError> {
    let folder = folder_for(home, journal);
    if result.is_err() && folder.exists() {
        fs::remove_dir_all(&folder)?;
    }
    result
}

fn off_the_list(home: &Home, journal: &Id) -> Result<(), DaemonError> {
    change_list(home, |all| all.retain(|w| w.journal() != Some(*journal)))
}

pub(crate) fn change_list(
    home: &Home,
    change: impl FnOnce(&mut Vec<Waiting>),
) -> Result<(), DaemonError> {
    let _one = LIST.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = waiting(home)?;
    change(&mut all);
    save(home, &all)
}

/// As in a join, but we are a member already: no invite and no admit.
async fn fetch(
    home: &Home,
    item: &Waiting,
    link: &Link,
    via: Option<Via>,
    dialer: &Dialer,
) -> Result<(), DaemonError> {
    let mine = me::list(home)?
        .into_iter()
        .find(|m| m.branch == item.branch)
        .ok_or(DaemonError::NoIdentity)?;
    let id = mine.id;
    let login = JoinLogin {
        me: Some(Me {
            identity: id,
            device: mine.device,
        }),
        log: IdentityStore::open(&home.identities_dir())?.entries(&id)?,
        admit: None,
        needs_history: true,
        snapshot: link.snapshot,
    };
    let peers = peers_to_try(link, via);
    let (start, from) = fetch_from_any(dialer, &peers, link.journal, &login).await?;
    let (store, identity_store, identities) = start_copy(home, link, &start)?;
    finish_folder(home, item, link, Some(&from))?;
    let first = FirstSync {
        store,
        identity_store,
        identities,
        me: login.me,
    };
    let member = |store: &JournalStore| store.state().current().is_member(&id);
    first_sync(home, link, first, from, dialer, member).await?;
    Ok(())
}

/// The small local files, before the first sync: if we are stopped in it,
/// the journal opens next time and goes on. `me` is last: see `Have`.
fn finish_folder(
    home: &Home,
    item: &Waiting,
    link: &Link,
    from: Option<&PeerAddr>,
) -> Result<(), DaemonError> {
    let mut peers = KnownPeers::new();
    if let Some(from) = from {
        peers.add(from.id, from.addr);
    }
    for id in &link.peers {
        peers.add(*id, None);
    }
    known_peers::save(home, &link.journal, &peers)?;
    let folder = folder_for(home, &link.journal);
    fs::write(folder.join("name"), &item.name)?;
    fs::write(folder.join("me"), item.branch.to_string())?;
    Ok(())
}

/// Save to a new file first, then swap it in.
fn save(home: &Home, all: &[Waiting]) -> Result<(), DaemonError> {
    let text = serde_json::to_string(all).map_err(|_| DaemonError::BadSettings)?;
    let temp = home.link_dir().join(TEMP_FILE);
    fs::write(&temp, text)?;
    fs::rename(&temp, home.link_dir().join(FILE))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_during_the_first_sync_leaves_peers_to_go_on_with() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().to_path_buf());
        let id = Id::hash_of(b"journal");
        fs::create_dir_all(folder_for(&home, &id)).unwrap();
        assert!(matches!(have(&home, &id), Have::Half));
        let text = format!(
            "jrnl:{}?peer={}",
            crate::hex::id_to_hex(&id),
            "02".repeat(32)
        );
        let item = Waiting {
            branch: 3,
            link: text.clone(),
            name: "Club".to_string(),
            copy: None,
        };
        let from = PeerAddr {
            id: [1; 32],
            addr: None,
        };
        finish_folder(&home, &item, &read_link(&text).unwrap(), Some(&from)).unwrap();
        assert!(matches!(have(&home, &id), Have::Whole));
        let known = known_peers::load(&home, &id).unwrap();
        let ids: Vec<[u8; 32]> = known.all().iter().map(|p| p.id).collect();
        assert_eq!(ids, [[1; 32], [2; 32]]);
    }
}
