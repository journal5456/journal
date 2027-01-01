//! The main computer's side of linking (SPEC §4.4): open a request, say
//! yes, and save the answer. Listed in build.rs and
//! capabilities/main.json.

use std::path::Path;

use journal_core::display::{Sigil, proquint_name, sigil};
use journal_core::{Id, Seed, Zeroizing};
use journal_daemon::hex::id_to_hex;
use journal_daemon::linking::copies::save_copy;
use journal_daemon::linking::files::{MAX_REQUEST_BYTES, load_file, request_id};
use journal_daemon::linking::main_side::{self, Computer, JournalToLink, RequestPreview};
use journal_daemon::linking::places::{
    ANSWER_ENDING, REQUEST_ENDING, copies_folder, find_file, save_in, typed_folder,
};
use journal_daemon::sign::now_ms;
use journal_daemon::{DaemonError, journals, json, links};
use journal_sync::net::Shared;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::{JournalEntry, parse_id};
use crate::devices::{open_seed, reload_identities, renew_soon};
use crate::info::peers_for_link;
use crate::state::AppState;

type Reply<T> = Result<T, String>;

/// A request someone opened, before they say yes.
#[derive(Serialize)]
pub struct RequestOut {
    #[serde(flatten)]
    pub preview: RequestPreview,
    /// The file it came from, if you typed only its folder.
    pub file: String,
}

/// A journal you may share with a linked computer.
#[derive(Serialize)]
pub struct JournalChoice {
    #[serde(flatten)]
    pub journal: JournalEntry,
    /// That computer has a key for who you are here, so it likely has
    /// this journal too.
    pub has: bool,
}

#[derive(Serialize)]
pub struct ComputerOut {
    pub name: String,
    pub request: String,
    pub key_name: String,
    #[serde(serialize_with = "json::sigil")]
    pub key_sigil: Sigil,
}

/// What to put in an answer, and where to save it.
#[derive(Deserialize)]
pub struct AnswerPlan {
    pub journals: Vec<String>,
    pub folder: String,
    /// Put a copy of each journal there too.
    pub copies: bool,
}

#[derive(Serialize)]
pub struct AnswerOut {
    pub file: String,
    /// Where the copies are, if you asked for any.
    pub copies: Option<String>,
    /// Journals a copy can't be made of: forks and new volumes.
    pub not_copied: Vec<String>,
}

/// Open a request, to show its picture and name. Signs nothing.
#[tauri::command]
pub async fn preview_link(state: State<'_, AppState>, path: String) -> Reply<RequestOut> {
    let file = find_file(&path, REQUEST_ENDING).map_err(text)?;
    let bytes = load_file(&file, MAX_REQUEST_BYTES).map_err(text)?;
    Ok(RequestOut {
        preview: main_side::preview(&state.home, &bytes).map_err(text)?,
        file: file.display().to_string(),
    })
}

/// The computers you linked.
#[tauri::command]
pub async fn linked_computers(state: State<'_, AppState>) -> Reply<Vec<ComputerOut>> {
    let all = main_side::computers(&state.home).map_err(text)?;
    Ok(all
        .iter()
        .filter_map(|computer| {
            let request = computer.request()?;
            Some(ComputerOut {
                name: computer.name.clone(),
                request: id_to_hex(&request),
                key_name: proquint_name(&request),
                key_sigil: sigil(&request),
            })
        })
        .collect())
}

/// The journals you could share with the computer that made this request.
#[tauri::command]
pub async fn journals_to_link(
    state: State<'_, AppState>,
    request: String,
) -> Reply<Vec<JournalChoice>> {
    state.wait_ready().await;
    let request = parse_id(&request)?;
    let computers = main_side::computers(&state.home).map_err(text)?;
    let computer = computers.iter().find(|c| c.request() == Some(request));
    Ok(served(&state)
        .into_iter()
        .filter_map(|(id, name, _)| choice(&state, &id, name, computer))
        .collect())
}

/// None for a journal you have no identity in.
fn choice(
    state: &AppState,
    id: &Id,
    name: String,
    computer: Option<&Computer>,
) -> Option<JournalChoice> {
    let branch = journals::me_in(&state.home, id).ok()?.branch;
    Some(JournalChoice {
        journal: JournalEntry {
            id: id_to_hex(id),
            sigil: sigil(id),
            name,
        },
        has: computer.is_some_and(|c| c.key_for(branch).is_some()),
    })
}

/// Link the computer whose request you just looked at, and save the
/// answer. `request` is what you were shown: if the file changed since
/// then, nothing is signed.
#[tauri::command]
pub async fn link_computer(
    state: State<'_, AppState>,
    file: String,
    request: String,
    name: String,
    plan: AnswerPlan,
    passphrase: String,
) -> Reply<AnswerOut> {
    let passphrase = Zeroizing::new(passphrase);
    let request = parse_id(&request)?;
    let bytes = same_request(Path::new(&file), &request)?;
    let home = state.home.clone();
    save_answer(&state, &request, &plan, &passphrase, |seed, items| {
        main_side::link(&home, seed, &bytes, &name, items, now_ms())
    })
    .await
}

/// The request you were shown, and no other.
fn same_request(file: &Path, shown: &Id) -> Reply<Vec<u8>> {
    let bytes = load_file(file, MAX_REQUEST_BYTES).map_err(text)?;
    if request_id(&bytes) != *shown {
        return Err("that file changed since you opened it; open it again".to_string());
    }
    Ok(bytes)
}

/// Share more journals with a computer you linked before.
#[tauri::command]
pub async fn add_linked_journals(
    state: State<'_, AppState>,
    request: String,
    plan: AnswerPlan,
    passphrase: String,
) -> Reply<AnswerOut> {
    let passphrase = Zeroizing::new(passphrase);
    let request = parse_id(&request)?;
    let home = state.home.clone();
    save_answer(&state, &request, &plan, &passphrase, |seed, items| {
        main_side::add_journals(&home, seed, &request, items, now_ms())
    })
    .await
}

/// Sign an answer, save it where you said, and send the new certs out.
pub(crate) async fn save_answer(
    state: &AppState,
    request: &Id,
    plan: &AnswerPlan,
    passphrase: &str,
    sign: impl FnOnce(&Seed, &[JournalToLink]) -> Result<Vec<u8>, DaemonError>,
) -> Reply<AnswerOut> {
    state.wait_ready().await;
    // Anything that can go wrong with the folder should, before we sign.
    let folder = typed_folder(&plan.folder).map_err(text)?;
    let picked = picked(state, &plan.journals)?;
    let items = items(state, &picked)?;
    let seed = open_seed(state, passphrase)?;
    let bytes = sign(&seed, &items).map_err(text)?;
    renew_soon(state, &seed);
    drop(seed);
    reload_identities(state);
    if let Some(server) = state.server().as_ref() {
        for (id, _, _) in &picked {
            server.node().sync_soon(id);
        }
    }
    let file = save_in(&folder, request, ANSWER_ENDING, &bytes).map_err(text)?;
    let mut out = AnswerOut {
        file: file.display().to_string(),
        copies: None,
        not_copied: Vec::new(),
    };
    if plan.copies {
        let copies = copies_folder(&file);
        out.not_copied = copy_all(state, &picked, &copies)?;
        out.copies = Some(copies.display().to_string());
    }
    Ok(out)
}

/// Save a copy of each journal. Returns the names of those that can't be.
fn copy_all(
    state: &AppState,
    picked: &[(Id, String, Shared)],
    copies: &Path,
) -> Reply<Vec<String>> {
    let mut left_out = Vec::new();
    for (_, name, shared) in picked {
        let local = shared.lock().map_err(|_| "the journal stopped working")?;
        let copied = save_copy(&state.home, &local.store, copies).map_err(|error| {
            format!("the answer is saved, but the copy of “{name}” is not: {error}")
        })?;
        if !copied {
            left_out.push(name.clone());
        }
    }
    Ok(left_out)
}

/// Each journal with a link that says where to fetch it.
fn items(state: &AppState, picked: &[(Id, String, Shared)]) -> Reply<Vec<JournalToLink>> {
    let mut items = Vec::new();
    for (_, name, shared) in picked {
        let peers = peers_for_link(state, shared, false)?.ok_or(
            "sync isn't running, so the other computer wouldn't know where to get your journals",
        )?;
        let local = shared.lock().map_err(|_| "the journal stopped working")?;
        items.push(JournalToLink {
            name: name.clone(),
            link: links::peers_link(&local.store, &peers),
        });
    }
    Ok(items)
}

fn picked(state: &AppState, ids: &[String]) -> Reply<Vec<(Id, String, Shared)>> {
    let wanted = ids
        .iter()
        .map(|id| parse_id(id))
        .collect::<Reply<Vec<Id>>>()?;
    if wanted.is_empty() {
        return Err("pick at least one journal".to_string());
    }
    let mut found = served(state);
    found.retain(|(id, _, _)| wanted.contains(id));
    if found.len() != wanted.len() {
        return Err("one of those journals isn't open; restart the app and try again".to_string());
    }
    Ok(found)
}

/// Every journal sync has open, with its name. Ones put away are not.
fn served(state: &AppState) -> Vec<(Id, String, Shared)> {
    let server = state.server();
    let Some(server) = server.as_ref() else {
        return Vec::new();
    };
    let all = server.served().iter();
    all.map(|s| (s.id, s.name.clone(), s.local.clone()))
        .collect()
}

fn text(error: DaemonError) -> String {
    error.to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_request_swapped_after_you_looked_is_refused() {
        let name = format!("journal-app-request-{}", std::process::id());
        let file = std::env::temp_dir().join(name);
        std::fs::write(&file, b"yours").unwrap();
        let shown = Id::hash_of(b"yours");
        assert_eq!(same_request(&file, &shown).unwrap(), b"yours");
        std::fs::write(&file, b"someone else's").unwrap();
        assert!(same_request(&file, &shown).is_err());
        std::fs::remove_file(&file).unwrap();
    }
}
