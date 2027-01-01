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

use journal_core::{Id, PublicKey, SecretKey, Zeroizing};
use journal_store::IdentityStore;

use crate::error::DaemonError;
use crate::hex::{from_hex, id_to_hex, to_hex};
use crate::home::{Home, create_private_file, make_private_dir};
use crate::linking::fetch;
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
/// until one of its keys is used, so saving it twice does no harm.
pub fn make_request(home: &Home) -> Result<Vec<u8>, DaemonError> {
    must_have_no_seed(home)?;
    home.make_folders()?;
    make_private_dir(&home.link_dir())?;
    if let Some(keys) = unused_request(home)? {
        return request_of(&keys);
    }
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

/// Be the same person as on the main computer, in the answer's journals.
/// All of it is checked first: a bad answer changes nothing. Then
/// `fetch::fetch_waiting` gets the journals. Returns how many are new.
pub fn take_answer(home: &Home, bytes: &[u8]) -> Result<usize, DaemonError> {
    must_have_no_seed(home)?;
    let answer = read_answer(bytes)?;
    let path = keys_path(home, &answer.request);
    if !path.exists() {
        return Err(bad("it is for some other computer"));
    }
    let mut keys = load_keys(&path)?;
    let used = pick_keys(&answer, &keys)?;
    let mine = me::list(home)?;
    let mut new = Vec::new();
    for (identity, at) in answer.identities.iter().zip(&used) {
        if !already_mine(&mine, identity, &keys[*at].public)? {
            if keys[*at].secret.is_none() {
                return Err(bad("its key was deleted here; make a new link request"));
            }
            new.push((identity, *at));
        }
    }

    let store = IdentityStore::open(&home.identities_dir())?;
    for identity in &answer.identities {
        store.add_many(&identity.log)?;
    }
    for (identity, at) in new {
        if let Some(secret) = &keys[at].secret {
            me::take_key(home, identity.branch, &identity.state.id, secret)?;
        }
    }
    // Each key now lives in `me/` alone, so deleting it there is enough.
    for at in used {
        keys[at].secret = None;
    }
    save_keys(&path, &keys)?;
    fetch::add_waiting(home, &answer.journals)
}

fn must_have_no_seed(home: &Home) -> Result<(), DaemonError> {
    match seed_state(home) {
        SeedState::None => Ok(()),
        SeedState::Plain | SeedState::Sealed => Err(DaemonError::HasSeed),
    }
}

/// For each identity, which of our keys its log certifies. One key each:
/// a key in two logs would link them in public.
fn pick_keys(answer: &LinkAnswer, keys: &[LinkKey]) -> Result<Vec<usize>, DaemonError> {
    let mut used = Vec::new();
    for identity in &answer.identities {
        let at = live_key(identity, keys)?;
        if used.contains(&at) {
            return Err(bad("two identities in it share a key"));
        }
        used.push(at);
    }
    Ok(used)
}

fn live_key(identity: &AnswerIdentity, keys: &[LinkKey]) -> Result<usize, DaemonError> {
    let mut found = None;
    for record in &identity.state.certs {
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

/// True if we took this identity on before. An error if it clashes with
/// one we have.
fn already_mine(
    mine: &[MyIdentity],
    identity: &AnswerIdentity,
    key: &PublicKey,
) -> Result<bool, DaemonError> {
    let id = identity.state.id;
    let Some(have) = mine
        .iter()
        .find(|m| m.branch == identity.branch || m.id == id)
    else {
        return Ok(false);
    };
    if have.branch != identity.branch || have.id != id || have.device.public_key() != *key {
        return Err(bad("it clashes with an identity already here"));
    }
    Ok(true)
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
