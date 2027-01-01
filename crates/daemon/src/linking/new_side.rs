//! The new computer's side of linking (SPEC §4.4): make keys, save a
//! request, and take in the answer.
//!
//! ```text
//! link/<request ID>.keys   our keys, one per line, in the request's order:
//!                          the public half, then the private half until it
//!                          moves to me/<branch>/device
//! link/waiting.json        journals still to fetch
//! ```

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use journal_core::identity::{IdentityState, build_identity};
use journal_core::{Id, PublicKey, SecretKey, Zeroizing};
use journal_store::IdentityStore;

use crate::error::DaemonError;
use crate::hex::{from_hex, id_to_hex, to_hex};
use crate::home::{Home, create_private_file, make_private_dir};
use crate::linking::fetch;
use crate::linking::fetch::Taken;
use crate::linking::files::{
    AnswerIdentity, LinkAnswer, LinkRequest, REQUEST_KEYS, bad, read_answer, request_id,
    write_request,
};
use crate::me::{self, MyIdentity};
use crate::seed_store::{SeedState, seed_state};
use crate::sign::random_32;

/// One key we made. `secret` is gone once an identity uses it.
struct LinkKey {
    public: PublicKey,
    secret: Option<Zeroizing<[u8; 32]>>,
}

/// A link request to take to the main computer. The same one comes back
/// until one of its keys is used, so saving it twice does no harm. If the
/// main computer says it is off, `start_over` is the way on.
pub fn make_request(home: &Home) -> Result<Vec<u8>, DaemonError> {
    must_have_no_seed(home)?;
    home.make_folders()?;
    make_private_dir(&home.link_dir())?;
    if let Some(keys) = unused_request(home)? {
        return request_of(&keys);
    }
    fresh_request(home)
}

/// Drop any request not used yet, and make a fresh one. For when the main
/// computer turned the old one off, or its answer was lost.
pub fn start_over(home: &Home) -> Result<Vec<u8>, DaemonError> {
    must_have_no_seed(home)?;
    home.make_folders()?;
    make_private_dir(&home.link_dir())?;
    while let Some(keys) = unused_request(home)? {
        fs::remove_file(keys_path(home, &request_id(&request_of(&keys)?)))?;
    }
    fresh_request(home)
}

fn fresh_request(home: &Home) -> Result<Vec<u8>, DaemonError> {
    let mut keys = Vec::new();
    for _ in 0..REQUEST_KEYS {
        let secret = Zeroizing::new(random_32()?);
        keys.push(LinkKey {
            public: SecretKey::from_bytes(&secret).public_key(),
            secret: Some(secret),
        });
    }
    let bytes = request_of(&keys)?;
    save_keys(&keys_path(home, &request_id(&bytes)), &keys)?;
    Ok(bytes)
}

/// This computer is you, but your seed is on another one (SPEC §4.4).
pub fn is_linked(home: &Home) -> bool {
    let Ok(mine) = me::list(home) else {
        return false;
    };
    seed_state(home) == SeedState::None && mine.iter().any(|me| has_link_key(home, me))
}

/// Is this identity's key one from our link requests? Only an answer gives
/// it one; an import that stopped halfway makes its own. If a key file
/// can't be read, say yes: a seed here could clash with the main
/// computer's.
fn has_link_key(home: &Home, me: &MyIdentity) -> bool {
    let Ok(inside) = fs::read_dir(home.link_dir()) else {
        return false;
    };
    let key = me.device.public_key();
    inside
        .flatten()
        .map(|item| item.path())
        .filter(|path| path.extension().is_some_and(|e| e == "keys"))
        .any(|path| load_keys(&path).map_or(true, |keys| keys.iter().any(|k| k.public == key)))
}

/// We made a request, and no answer used it yet.
pub fn has_request(home: &Home) -> bool {
    home.link_dir().is_dir() && unused_request(home).is_ok_and(|found| found.is_some())
}

/// Be the same person as on the main computer, in the answer's journals.
/// All of it is checked first: a bad answer changes nothing. Then
/// `fetch::fetch_waiting` gets the journals.
pub fn take_answer(home: &Home, bytes: &[u8]) -> Result<Taken, DaemonError> {
    must_have_no_seed(home)?;
    let answer = read_answer(bytes)?;
    let path = keys_path(home, &answer.request);
    if !path.exists() {
        return Err(bad("it is for some other computer"));
    }
    let mut keys = load_keys(&path)?;
    let store = IdentityStore::open(&home.identities_dir())?;
    let used = pick_keys(&store, &answer, &keys)?;
    let mine = me::list(home)?;
    let mut changes = Vec::new();
    for (identity, at) in answer.identities.iter().zip(&used) {
        let change = change_for(&mine, identity, &keys[*at].public)?;
        if change != Change::Nothing && keys[*at].secret.is_none() {
            return Err(bad(
                "its key was deleted or replaced here; make a new link request",
            ));
        }
        changes.push((identity, *at, change));
    }

    for identity in &answer.identities {
        store.add_many(&identity.log)?;
    }
    for (identity, at, change) in changes {
        let Some(secret) = &keys[at].secret else {
            continue;
        };
        match change {
            Change::Nothing => {}
            Change::New => me::take_key(home, identity.branch, &identity.state.id, secret)?,
            Change::NewKey => me::replace_key(home, identity.branch, secret)?,
        }
    }
    // Each key now lives in `me/` alone, so deleting it there is enough.
    for at in used {
        keys[at].secret = None;
    }
    save_keys(&path, &keys)?;
    fetch::take_journals(home, &answer.journals)
}

fn must_have_no_seed(home: &Home) -> Result<(), DaemonError> {
    match seed_state(home) {
        SeedState::None => Ok(()),
        SeedState::Plain | SeedState::Sealed => Err(DaemonError::HasSeed),
    }
}

/// For each identity, which of our keys its log certifies. One key each:
/// a key in two logs would link them in public.
fn pick_keys(
    store: &IdentityStore,
    answer: &LinkAnswer,
    keys: &[LinkKey],
) -> Result<Vec<usize>, DaemonError> {
    let mut used = Vec::new();
    for identity in &answer.identities {
        // With what we know already: an old answer may miss a later revoke.
        let mut log = store.entries(&identity.state.id)?;
        log.extend(identity.log.iter().cloned());
        let state = build_identity(&identity.state.id, &log)
            .map_err(|_| bad("an identity in it is damaged"))?;
        let at = live_key(&state, keys)?;
        if used.contains(&at) {
            return Err(bad("two identities in it share a key"));
        }
        used.push(at);
    }
    Ok(used)
}

fn live_key(state: &IdentityState, keys: &[LinkKey]) -> Result<usize, DaemonError> {
    let mut found = None;
    for record in &state.certs {
        let key = record.cert.device_pub;
        let Some(at) = keys.iter().position(|k| k.public == key) else {
            continue;
        };
        if record.revoked.is_none() {
            if found.is_some_and(|other| other != at) {
                return Err(bad("an identity in it has two keys from here"));
            }
            found = Some(at);
        }
    }
    found.ok_or(bad("an identity in it has no live key from this computer"))
}

/// What taking in an identity changes here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// We took it on before, with this key.
    Nothing,
    New,
    /// We have it, but this computer was linked again with a new key.
    NewKey,
}

/// An error if it clashes with an identity we have.
fn change_for(
    mine: &[MyIdentity],
    identity: &AnswerIdentity,
    key: &PublicKey,
) -> Result<Change, DaemonError> {
    let id = identity.state.id;
    let Some(have) = mine
        .iter()
        .find(|m| m.branch == identity.branch || m.id == id)
    else {
        return Ok(Change::New);
    };
    if have.branch != identity.branch || have.id != id {
        return Err(bad("it clashes with an identity already here"));
    }
    if have.device.public_key() != *key {
        return Ok(Change::NewKey);
    }
    Ok(Change::Nothing)
}

fn request_of(keys: &[LinkKey]) -> Result<Vec<u8>, DaemonError> {
    write_request(&LinkRequest {
        keys: keys.iter().map(|k| k.public).collect(),
    })
}

/// A request we made whose keys are all still unused.
fn unused_request(home: &Home) -> Result<Option<Vec<LinkKey>>, DaemonError> {
    for item in fs::read_dir(home.link_dir())? {
        let path = item?.path();
        if path.extension().is_none_or(|e| e != "keys") {
            continue;
        }
        let keys = load_keys(&path)?;
        if keys.iter().all(|k| k.secret.is_some()) {
            return Ok(Some(keys));
        }
    }
    Ok(None)
}

fn keys_path(home: &Home, request: &Id) -> PathBuf {
    home.link_dir().join(format!("{}.keys", id_to_hex(request)))
}

/// Save to a new file first, then swap it in, so keys are never half saved.
fn save_keys(path: &Path, keys: &[LinkKey]) -> Result<(), DaemonError> {
    let mut text = Zeroizing::new(String::new());
    for key in keys {
        text.push_str(&to_hex(key.public.as_bytes()));
        if let Some(secret) = &key.secret {
            text.push(' ');
            text.push_str(&Zeroizing::new(to_hex(&**secret)));
        }
        text.push('\n');
    }
    let temp = path.with_extension("new");
    if temp.exists() {
        fs::remove_file(&temp)?;
    }
    let mut file = create_private_file(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temp, path)?;
    Ok(())
}

fn load_keys(path: &Path) -> Result<Vec<LinkKey>, DaemonError> {
    let text = Zeroizing::new(fs::read_to_string(path)?);
    let damaged = || bad("this computer's own link keys are damaged");
    let mut keys = Vec::new();
    for line in text.lines() {
        let (public, secret) = match line.split_once(' ') {
            Some((public, secret)) => (public, Some(secret)),
            None => (line, None),
        };
        let public = from_hex(public).ok_or_else(damaged)?;
        let secret = secret
            .map(|s| bytes_32(s).ok_or_else(damaged))
            .transpose()?;
        keys.push(LinkKey {
            public: PublicKey::from_bytes(&public).map_err(|_| damaged())?,
            secret,
        });
    }
    Ok(keys)
}

fn bytes_32(hex: &str) -> Option<Zeroizing<[u8; 32]>> {
    let bytes = Zeroizing::new(from_hex(hex)?);
    Some(Zeroizing::new(bytes.as_slice().try_into().ok()?))
}
