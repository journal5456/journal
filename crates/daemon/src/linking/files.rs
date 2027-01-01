//! The two link files (SPEC §4.4). Both may come from a stranger, so each
//! is read with its size checked first, and any odd part makes it bad.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use journal_core::cbor::{Value, decode_prefix, encode};
use journal_core::fields::{
    check_known_keys, field, get_bytes, get_id, get_text, get_u32, get_u64,
};
use journal_core::identity::{IdentityState, LogStatus, build_identity};
use journal_core::limits::MAX_JOURNAL_NAME_CHARS;
use journal_core::{Id, PublicKey, SignedEnvelope, open_envelope};

use crate::error::DaemonError;
use crate::home::create_private_file;
use crate::links::{Link, read_link};

/// Keys in a new request: one for each identity you may use there.
pub const REQUEST_KEYS: usize = 64;
pub const MAX_REQUEST_BYTES: usize = 4 * 1024;
pub const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ANSWER_JOURNALS: usize = 1_000;
pub const MAX_LOG_ENTRIES: usize = 1_000;

const REQUEST_KIND: &str = "jrnl-link-request";
const ANSWER_KIND: &str = "jrnl-link-answer";
const VERSION: u64 = 1;

/// Map keys of both files: what it is, and its version.
const KIND: u64 = 0;
const FILE_VERSION: u64 = 1;
const KEYS: u64 = 2;
const REQUEST: u64 = 2;
const IDENTITIES: u64 = 3;
const JOURNALS: u64 = 4;
/// In one identity.
const BRANCH: u64 = 0;
const MAIN_KEY: u64 = 1;
const LOG: u64 = 2;
/// In one journal.
const LINK: u64 = 1;
const NAME: u64 = 2;

/// The public keys a new computer made. No secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRequest {
    pub keys: Vec<PublicKey>,
}

/// What the main computer hands back. No keys, but it shows that these
/// identities are all you.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkAnswer {
    /// The request it answers: see `request_id`.
    pub request: Id,
    pub identities: Vec<AnswerIdentity>,
    pub journals: Vec<AnswerJournal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerIdentity {
    /// Its seed branch.
    pub branch: u32,
    /// The main computer's own key for it.
    pub main_key: PublicKey,
    /// The identity's whole log, as the reader checked it.
    pub log: Vec<SignedEnvelope>,
    pub state: IdentityState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerJournal {
    /// The branch of the identity you use there.
    pub branch: u32,
    /// Its link, with peers and no invite.
    pub link: String,
    pub name: String,
}

/// A request's ID: the hash of its file. Its sigil and name show on both
/// computers.
pub fn request_id(bytes: &[u8]) -> Id {
    Id::hash_of(bytes)
}

pub fn write_request(request: &LinkRequest) -> Result<Vec<u8>, DaemonError> {
    let keys = request.keys.iter().map(key_value).collect();
    to_bytes(&Value::Map(vec![
        (Value::Uint(KIND), Value::Text(REQUEST_KIND.to_string())),
        (Value::Uint(FILE_VERSION), Value::Uint(VERSION)),
        (Value::Uint(KEYS), Value::Array(keys)),
    ]))
}

pub fn read_request(bytes: &[u8]) -> Result<LinkRequest, DaemonError> {
    let map = open_file(bytes, MAX_REQUEST_BYTES, REQUEST_KIND)?;
    check_known_keys(&map, &[KIND, FILE_VERSION, KEYS]).map_err(damaged)?;
    let mut keys = Vec::new();
    for item in list(&map, KEYS, REQUEST_KEYS)? {
        let Value::Bytes(key) = item else {
            return Err(bad("it is damaged"));
        };
        let key = PublicKey::from_bytes(key).map_err(damaged)?;
        if keys.contains(&key) {
            return Err(bad("a key is in it twice"));
        }
        keys.push(key);
    }
    if keys.is_empty() {
        return Err(bad("it has no keys"));
    }
    Ok(LinkRequest { keys })
}

pub fn write_answer(answer: &LinkAnswer) -> Result<Vec<u8>, DaemonError> {
    let identities = answer.identities.iter().map(identity_value).collect();
    let journals = answer.journals.iter().map(journal_value).collect();
    to_bytes(&Value::Map(vec![
        (Value::Uint(KIND), Value::Text(ANSWER_KIND.to_string())),
        (Value::Uint(FILE_VERSION), Value::Uint(VERSION)),
        (
            Value::Uint(REQUEST),
            Value::Bytes(answer.request.to_bytes().to_vec()),
        ),
        (Value::Uint(IDENTITIES), Value::Array(identities)),
        (Value::Uint(JOURNALS), Value::Array(journals)),
    ]))
}

/// Read an answer and check each log is whole and valid. Whether it is
/// for this computer is checked when it is taken in.
pub fn read_answer(bytes: &[u8]) -> Result<LinkAnswer, DaemonError> {
    let map = open_file(bytes, MAX_ANSWER_BYTES, ANSWER_KIND)?;
    let known = [KIND, FILE_VERSION, REQUEST, IDENTITIES, JOURNALS];
    check_known_keys(&map, &known).map_err(damaged)?;
    let mut identities: Vec<AnswerIdentity> = Vec::new();
    for item in list(&map, IDENTITIES, REQUEST_KEYS)? {
        let identity = read_identity(item)?;
        let twice =
            |i: &AnswerIdentity| i.branch == identity.branch || i.state.id == identity.state.id;
        if identities.iter().any(twice) {
            return Err(bad("an identity is in it twice"));
        }
        identities.push(identity);
    }
    let mut journals: Vec<AnswerJournal> = Vec::new();
    let mut seen = BTreeSet::new();
    for item in list(&map, JOURNALS, MAX_ANSWER_JOURNALS)? {
        let (journal, id) = read_journal(item)?;
        if !identities.iter().any(|i| i.branch == journal.branch) {
            return Err(bad("a journal in it has no identity"));
        }
        if !seen.insert(id) {
            return Err(bad("a journal is in it twice"));
        }
        journals.push(journal);
    }
    Ok(LinkAnswer {
        request: get_id(&map, REQUEST).map_err(damaged)?,
        identities,
        journals,
    })
}

/// Read a file someone picked, but never more than `limit` bytes of it.
pub fn load_file(path: &Path, limit: usize) -> Result<Vec<u8>, DaemonError> {
    let most = u64::try_from(limit).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    File::open(path)?
        .take(most.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(bad("it is too big"));
    }
    Ok(bytes)
}

/// Save to a new file only you can read. Never replaces a file.
pub fn save_file(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    let mut file = create_private_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

pub(crate) fn bad(why: &'static str) -> DaemonError {
    DaemonError::BadLinkFile(why)
}

fn damaged<E>(_: E) -> DaemonError {
    bad("it is damaged")
}

fn to_bytes(value: &Value) -> Result<Vec<u8>, DaemonError> {
    encode(value).map_err(damaged)
}

/// Size, then encoding, then that it is the right kind and version.
fn open_file(bytes: &[u8], limit: usize, kind: &str) -> Result<Value, DaemonError> {
    if bytes.len() > limit {
        return Err(bad("it is too big"));
    }
    let (map, used) = decode_prefix(bytes).map_err(damaged)?;
    if used != bytes.len() {
        return Err(bad("it is damaged"));
    }
    if get_text(&map, KIND).ok() != Some(kind) {
        return Err(bad("it is some other kind of file"));
    }
    if get_u64(&map, FILE_VERSION).map_err(damaged)? != VERSION {
        return Err(bad("it is from a newer app; update this one"));
    }
    Ok(map)
}

fn list(map: &Value, key: u64, most: usize) -> Result<&[Value], DaemonError> {
    match field(map, key).map_err(damaged)? {
        Value::Array(items) if items.len() <= most => Ok(items),
        Value::Array(_) => Err(bad("it holds too much")),
        _ => Err(bad("it is damaged")),
    }
}

fn key_value(key: &PublicKey) -> Value {
    Value::Bytes(key.as_bytes().to_vec())
}

fn identity_value(identity: &AnswerIdentity) -> Value {
    let log = identity
        .log
        .iter()
        .map(|entry| Value::Bytes(entry.to_bytes()))
        .collect();
    Value::Map(vec![
        (Value::Uint(BRANCH), Value::Uint(u64::from(identity.branch))),
        (Value::Uint(MAIN_KEY), key_value(&identity.main_key)),
        (Value::Uint(LOG), Value::Array(log)),
    ])
}

fn journal_value(journal: &AnswerJournal) -> Value {
    Value::Map(vec![
        (Value::Uint(BRANCH), Value::Uint(u64::from(journal.branch))),
        (Value::Uint(LINK), Value::Text(journal.link.clone())),
        (Value::Uint(NAME), Value::Text(journal.name.clone())),
    ])
}

fn read_identity(item: &Value) -> Result<AnswerIdentity, DaemonError> {
    check_known_keys(item, &[BRANCH, MAIN_KEY, LOG]).map_err(damaged)?;
    let main_key = get_bytes(item, MAIN_KEY).map_err(damaged)?;
    let mut log = Vec::new();
    for entry in list(item, LOG, MAX_LOG_ENTRIES)? {
        let Value::Bytes(entry) = entry else {
            return Err(bad("it is damaged"));
        };
        log.push(open_envelope(entry).map_err(damaged)?);
    }
    Ok(AnswerIdentity {
        branch: get_u32(item, BRANCH).map_err(damaged)?,
        main_key: PublicKey::from_bytes(main_key).map_err(damaged)?,
        state: whole_log(&log)?,
        log,
    })
}

/// The log starts with its inception, and every entry has its place.
pub(crate) fn whole_log(log: &[SignedEnvelope]) -> Result<IdentityState, DaemonError> {
    let first = log.first().ok_or(bad("an identity in it is empty"))?;
    let state = build_identity(&first.id, log).map_err(damaged)?;
    if state.status != LogStatus::Open {
        return Err(bad("an identity in it is retired or in dispute"));
    }
    if !state.rejected.is_empty() || !state.not_placed.is_empty() {
        return Err(bad("an identity in it is not whole"));
    }
    Ok(state)
}

fn read_journal(item: &Value) -> Result<(AnswerJournal, Id), DaemonError> {
    check_known_keys(item, &[BRANCH, LINK, NAME]).map_err(damaged)?;
    let link = get_text(item, LINK).map_err(damaged)?;
    let id = plain_link(link)?.journal;
    let name = get_text(item, NAME).map_err(damaged)?;
    if name.chars().count() > MAX_JOURNAL_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(bad("a journal's name in it is bad"));
    }
    let journal = AnswerJournal {
        branch: get_u32(item, BRANCH).map_err(damaged)?,
        link: link.to_string(),
        name: name.to_string(),
    };
    Ok((journal, id))
}

/// A journal link with no invite in it: an invite is a secret, and these
/// files hold none.
pub(crate) fn plain_link(text: &str) -> Result<Link, DaemonError> {
    let link = read_link(text).map_err(|_| bad("a journal's link in it is bad"))?;
    if link.secret.is_some() {
        return Err(bad("a journal's link in it has an invite"));
    }
    Ok(link)
}
