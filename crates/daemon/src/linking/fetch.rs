//! Fetching the journals an answer named, as the member you already are
//! (SPEC §4.4). They wait in `link/waiting.json` until some peer answers.

use std::fs;
use std::io::ErrorKind;

use journal_core::Id;
use journal_store::{IdentityStore, JournalStore};
use journal_sync::join::JoinLogin;
use journal_sync::session::Me;
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;
use crate::home::Home;
use crate::journals::folder_for;
use crate::linking::files::{AnswerJournal, bad};
use crate::links::{Link, read_link};
use crate::me;
use crate::net_join::{FirstSync, fetch_from_any, first_sync, peers_to_try, start_copy};
use crate::node::Node;
use crate::peer::Via;

const FILE: &str = "waiting.json";
const TEMP_FILE: &str = "waiting.json.new";

/// A journal still to fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    branch: u32,
    link: String,
    pub name: String,
}

impl Waiting {
    pub fn journal(&self) -> Option<Id> {
        read_link(&self.link).ok().map(|link| link.journal)
    }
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

/// Add journals we don't have yet. Returns how many are new. A damaged
/// list is replaced: the answer says it all again.
pub(crate) fn add_waiting(home: &Home, journals: &[AnswerJournal]) -> Result<usize, DaemonError> {
    let mut all = waiting(home).unwrap_or_default();
    let mut new = 0;
    for journal in journals {
        let id = read_link(&journal.link)?.journal;
        if folder_for(home, &id).exists() {
            continue;
        }
        let item = Waiting {
            branch: journal.branch,
            link: journal.link.clone(),
            name: journal.name.clone(),
        };
        // A newer answer may name better peers.
        match all.iter_mut().find(|w| w.journal() == Some(id)) {
            Some(old) => *old = item,
            None => {
                all.push(item);
                new += 1;
            }
        }
    }
    save(home, &all)?;
    Ok(new)
}

/// Fetch one waiting journal from its link's peers and `via`. On success
/// it is off the list and ready to open. On failure it stays on.
pub async fn fetch_waiting(
    home: &Home,
    item: &Waiting,
    via: Option<Via>,
    node: &Node,
) -> Result<(), DaemonError> {
    let link = read_link(&item.link)?;
    let folder = folder_for(home, &link.journal);
    if !folder.exists() {
        let fetched = fetch(home, item, &link, via, node).await;
        if fetched.is_err() && folder.exists() {
            // Leave nothing half done, so trying again starts clean.
            fs::remove_dir_all(&folder)?;
        }
        fetched?;
    }
    let mut all = waiting(home)?;
    all.retain(|w| w.journal() != Some(link.journal));
    save(home, &all)
}

/// As in a join, but we are a member already: no invite and no admit.
async fn fetch(
    home: &Home,
    item: &Waiting,
    link: &Link,
    via: Option<Via>,
    node: &Node,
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
    let (start, from) = fetch_from_any(node, &peers, link.journal, &login).await?;
    let (store, identity_store, identities) = start_copy(home, link, &start)?;
    let folder = folder_for(home, &link.journal);
    fs::write(folder.join("me"), item.branch.to_string())?;
    fs::write(folder.join("name"), &item.name)?;
    let first = FirstSync {
        store,
        identity_store,
        identities,
        me: login.me,
    };
    let member = |store: &JournalStore| store.state().current().is_member(&id);
    first_sync(home, link, first, from, node, member).await?;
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
