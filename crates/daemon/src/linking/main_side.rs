//! The main computer's side of linking (SPEC §4.4): sign a cert for one
//! key per identity, and write the answer. Which keys are one computer is
//! kept here alone, in `linked_computers.json`.

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};

use journal_core::display::{Sigil, proquint_name, sigil};
use journal_core::identity::{DeviceCert, DeviceKind, IdentityFacts, JournalScope, LogStatus};
use journal_core::limits::MAX_LABEL_CHARS;
use journal_core::{Id, PublicKey, Seed, SignedEnvelope};
use serde::{Deserialize, Serialize};

use crate::devices::{add_to_log, read_log};
use crate::error::DaemonError;
use crate::hex::{from_hex, id_from_hex, id_to_hex, to_hex};
use crate::home::Home;
use crate::journals;
use crate::json;
use crate::linking::files::{
    AnswerIdentity, AnswerJournal, LinkAnswer, MAX_ANSWER_BYTES, MAX_ANSWER_JOURNALS,
    MAX_LOG_ENTRIES, bad, plain_link, read_answer, read_request, request_id, whole_log,
    write_answer,
};
use crate::me::{self, MyIdentity, YEAR_MS};
use crate::pairing::WEB_ACTIONS;

const FILE: &str = "linked_computers.json";
const TEMP_FILE: &str = "linked_computers.json.new";

/// More than one new cert can take in an answer.
const CERT_ROOM: usize = 2 * 1024;

/// One computer you linked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    /// Its request's ID, as hex.
    request: String,
    /// Your own name for it. Never signed or sent.
    pub name: String,
    keys: Vec<ComputerKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ComputerKey {
    /// As hex.
    key: String,
    /// The branch of the identity it is for, once picked.
    branch: Option<u32>,
}

/// What the app shows before you say yes.
#[derive(Debug, Clone, Serialize)]
pub struct RequestPreview {
    #[serde(serialize_with = "json::id")]
    pub request: Id,
    /// To check against the new computer.
    pub key_name: String,
    #[serde(serialize_with = "json::sigil")]
    pub key_sigil: Sigil,
    /// Your name for it, if you linked it before.
    pub known_as: Option<String>,
}

/// A journal to share with the computer: its name, and its link with peers
/// and no invite (`links::peers_link`).
#[derive(Debug, Clone)]
pub struct JournalToLink {
    pub name: String,
    pub link: String,
}

pub fn preview(home: &Home, request: &[u8]) -> Result<RequestPreview, DaemonError> {
    read_request(request)?;
    let id = request_id(request);
    Ok(RequestPreview {
        request: id,
        key_name: proquint_name(&id),
        key_sigil: sigil(&id),
        known_as: computer(&computers(home)?, &id).map(|c| c.name.clone()),
    })
}

/// Link the computer that made this request. Returns the answer file.
pub fn link(
    home: &Home,
    seed: &Seed,
    request: &[u8],
    name: &str,
    journals: &[JournalToLink],
    now: u64,
) -> Result<Vec<u8>, DaemonError> {
    let keys = read_request(request)?.keys;
    let id = request_id(request);
    let mut all = computers(home)?;
    if computer(&all, &id).is_none() {
        let new = Computer {
            request: id_to_hex(&id),
            name: checked_name(name)?,
            keys: new_keys(home, &keys)?,
        };
        all.push(new);
    }
    answer(home, seed, all, &id, journals, now)
}

/// Share more journals with a computer you linked before, with no new
/// request. Returns a new answer file.
pub fn add_journals(
    home: &Home,
    seed: &Seed,
    request: &Id,
    journals: &[JournalToLink],
    now: u64,
) -> Result<Vec<u8>, DaemonError> {
    answer(home, seed, computers(home)?, request, journals, now)
}

/// The computers you linked. A damaged file is an error: starting over
/// could give a used key to another identity, and link the two.
pub fn computers(home: &Home) -> Result<Vec<Computer>, DaemonError> {
    let text = match fs::read_to_string(home.dir().join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    serde_json::from_str(&text).map_err(|_| DaemonError::BadComputersFile)
}

impl Computer {
    pub fn request(&self) -> Option<Id> {
        id_from_hex(&self.request)
    }

    /// Its key for the identity on this branch, if it has one.
    pub fn key_for(&self, branch: u32) -> Option<PublicKey> {
        let found = self.keys.iter().find(|k| k.branch == Some(branch))?;
        read_key(&found.key)
    }

    /// The key for this branch, picking an unused one if there is none.
    fn pick_key(&mut self, branch: u32) -> Result<(), DaemonError> {
        if self.keys.iter().any(|k| k.branch == Some(branch)) {
            return Ok(());
        }
        let free = self.keys.iter_mut().find(|k| k.branch.is_none());
        free.ok_or(DaemonError::OutOfLinkKeys)?.branch = Some(branch);
        Ok(())
    }
}

/// Everything is checked, and the picked keys are saved, before anything
/// is signed. So a crash can't lead to one key in two logs.
fn answer(
    home: &Home,
    seed: &Seed,
    mut all: Vec<Computer>,
    request: &Id,
    wanted: &[JournalToLink],
    now: u64,
) -> Result<Vec<u8>, DaemonError> {
    if wanted.is_empty() || wanted.len() > MAX_ANSWER_JOURNALS {
        return Err(bad("pick between 1 and 1000 journals"));
    }
    let hex = id_to_hex(request);
    let this = all
        .iter_mut()
        .find(|c| c.request == hex)
        .ok_or(DaemonError::NoSuchComputer)?;
    let (people, journals) = gather(home, wanted)?;
    for me in &people {
        this.pick_key(me.branch)?;
        may_certify(home, me, this)?;
    }
    let mut answer = LinkAnswer {
        request: *request,
        identities: identities(home, &people)?,
        journals,
    };
    must_fit(&answer)?;
    let this = this.clone();
    save(home, &all)?;
    for me in &people {
        let key = this
            .key_for(me.branch)
            .ok_or(DaemonError::BadComputersFile)?;
        certify(home, seed, me, key, now)?;
    }
    answer.identities = identities(home, &people)?;
    write_answer(&answer)
}

/// The other computer will take this, with room for a new cert in each
/// log. It is read just as the other computer will.
fn must_fit(answer: &LinkAnswer) -> Result<(), DaemonError> {
    let bytes = write_answer(answer)?;
    let room = answer.identities.len() * CERT_ROOM;
    if bytes.len() + room > MAX_ANSWER_BYTES {
        return Err(bad("it would be too big; pick fewer journals"));
    }
    if answer
        .identities
        .iter()
        .any(|i| i.log.len() >= MAX_LOG_ENTRIES)
    {
        return Err(bad("one of your identities has too long a history"));
    }
    read_answer(&bytes)?;
    Ok(())
}

/// Your identities as they are now, for an answer.
fn identities(home: &Home, people: &[MyIdentity]) -> Result<Vec<AnswerIdentity>, DaemonError> {
    let mut identities = Vec::new();
    for me in people {
        let log = clean_log(home, me)?;
        identities.push(AnswerIdentity {
            branch: me.branch,
            main_key: me.device.public_key(),
            state: whole_log(&log)?,
            log,
        });
    }
    Ok(identities)
}

/// Who you are in each journal. A fork shares its parent's identity, so
/// there may be fewer people than journals.
fn gather(
    home: &Home,
    wanted: &[JournalToLink],
) -> Result<(Vec<MyIdentity>, Vec<AnswerJournal>), DaemonError> {
    let mut people: Vec<MyIdentity> = Vec::new();
    let mut journals = Vec::new();
    let mut seen = BTreeSet::new();
    for item in wanted {
        let id = plain_link(&item.link)?.journal;
        if !seen.insert(id) {
            continue;
        }
        let me = journals::me_in(home, &id)?;
        journals.push(AnswerJournal {
            branch: me.branch,
            link: item.link.clone(),
            name: item.name.clone(),
        });
        if !people.iter().any(|p| p.branch == me.branch) {
            people.push(me);
        }
    }
    Ok((people, journals))
}

/// The identity is in good order, and you didn't turn this computer's key
/// off: certifying it again would bring a thief's entries back (SPEC §4.5).
fn may_certify(home: &Home, me: &MyIdentity, computer: &Computer) -> Result<(), DaemonError> {
    let (_, state) = read_log(home, me)?;
    if state.status != LogStatus::Open {
        return Err(bad("one of your identities is retired or in dispute"));
    }
    let key = computer
        .key_for(me.branch)
        .ok_or(DaemonError::BadComputersFile)?;
    let mut certs = state
        .certs
        .iter()
        .filter(|r| r.cert.device_pub == key)
        .peekable();
    if certs.peek().is_some() && certs.all(|r| r.revoked.is_some()) {
        return Err(DaemonError::ComputerIsOff);
    }
    Ok(())
}

/// A one-year cert for everything but moderating, unless it has a live one.
fn certify(
    home: &Home,
    seed: &Seed,
    me: &MyIdentity,
    key: PublicKey,
    now: u64,
) -> Result<(), DaemonError> {
    let (_, state) = read_log(home, me)?;
    let live = state
        .certs
        .iter()
        .any(|r| r.cert.device_pub == key && r.revoked.is_none() && r.cert.expires > now);
    if live {
        return Ok(());
    }
    let mut devices: Vec<PublicKey> = Vec::new();
    for record in state
        .certs
        .iter()
        .filter(|r| r.cert.kind != DeviceKind::Web)
    {
        if !devices.contains(&record.cert.device_pub) {
            devices.push(record.cert.device_pub);
        }
    }
    let cert = DeviceCert {
        device_pub: key,
        kind: DeviceKind::App,
        label: format!("device {}", devices.len() + 1),
        journals: JournalScope::All,
        actions: WEB_ACTIONS.to_vec(),
        expires: now.saturating_add(YEAR_MS),
    };
    add_to_log(home, seed, me, &IdentityFacts::DeviceCert(cert))?;
    Ok(())
}

/// The identity's log in order, without entries that lost or don't fit.
fn clean_log(home: &Home, me: &MyIdentity) -> Result<Vec<SignedEnvelope>, DaemonError> {
    let (mut log, state) = read_log(home, me)?;
    log.retain(|entry| {
        !state.not_placed.contains(&entry.id)
            && !state.rejected.iter().any(|(id, _)| *id == entry.id)
    });
    log.sort_by_key(|entry| entry.envelope.seq);
    Ok(log)
}

/// A new computer's keys. One already in one of your logs belongs to that
/// identity, even if our list was lost.
fn new_keys(home: &Home, keys: &[PublicKey]) -> Result<Vec<ComputerKey>, DaemonError> {
    let mut found: Vec<ComputerKey> = keys
        .iter()
        .map(|key| ComputerKey {
            key: to_hex(key.as_bytes()),
            branch: None,
        })
        .collect();
    for me in me::list(home)? {
        let (_, state) = read_log(home, &me)?;
        for record in &state.certs {
            if let Some(at) = keys.iter().position(|k| *k == record.cert.device_pub) {
                found[at].branch = Some(me.branch);
            }
        }
    }
    Ok(found)
}

fn checked_name(name: &str) -> Result<String, DaemonError> {
    let name = name.trim();
    let fits = (1..=MAX_LABEL_CHARS).contains(&name.chars().count());
    if !fits || name.chars().any(char::is_control) {
        return Err(bad("give the computer a name, up to 64 letters"));
    }
    Ok(name.to_string())
}

fn computer<'a>(all: &'a [Computer], request: &Id) -> Option<&'a Computer> {
    all.iter().find(|c| c.request() == Some(*request))
}

fn read_key(hex: &str) -> Option<PublicKey> {
    PublicKey::from_bytes(&from_hex(hex)?).ok()
}

/// Save to a new file first, then swap it in.
fn save(home: &Home, all: &[Computer]) -> Result<(), DaemonError> {
    let text = serde_json::to_string(all).map_err(|_| DaemonError::BadSettings)?;
    let temp = home.dir().join(TEMP_FILE);
    // Windows only syncs a file through the handle that wrote it.
    let mut file = fs::File::create(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp, home.dir().join(FILE))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_must_have_room_for_one_more_cert() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().to_path_buf());
        home.make_folders().unwrap();
        let seed = Seed::from_bytes([7; 32]);
        let me = me::new_identity(&home, &seed).unwrap();
        let mut answer = LinkAnswer {
            request: me.id,
            identities: identities(&home, &[me]).unwrap(),
            journals: Vec::new(),
        };
        must_fit(&answer).unwrap();
        let entry = answer.identities[0].log[1].clone();
        answer.identities[0].log.resize(MAX_LOG_ENTRIES, entry);
        let error = must_fit(&answer).unwrap_err().to_string();
        assert!(error.contains("too long a history"), "{error}");
    }
}
