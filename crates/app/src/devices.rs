//! Your devices in the open journal, renewing their certs, and changing
//! your passphrase.

use journal_core::Zeroizing;
use journal_core::{Id, Seed};
use journal_daemon::devices::{self, DeviceItem};
use journal_daemon::journals;
use journal_daemon::pairing::{self, PairPreview};
use journal_daemon::seed_store;
use journal_daemon::server::Server;
use journal_daemon::sign::now_ms;
use journal_daemon::turn_off;
use journal_sync::net::Shared;
use tauri::State;

use crate::linked::needs_seed;
use crate::state::AppState;

type Reply<T> = Result<T, String>;

/// Your devices in the open journal, this one first.
#[tauri::command]
pub async fn devices(state: State<'_, AppState>) -> Reply<Vec<DeviceItem>> {
    let id = open_id(&state)?;
    let mine = journals::me_in(&state.home, &id).map_err(|e| e.to_string())?;
    devices::devices(&state.home, &mine).map_err(|e| e.to_string())
}

/// Give this device a fresh year in the open journal, and renew any
/// other cert of yours that expires soon.
#[tauri::command]
pub async fn renew_device(state: State<'_, AppState>, passphrase: String) -> Reply<()> {
    let passphrase = Zeroizing::new(passphrase);
    let id = open_id(&state)?;
    let mine = journals::me_in(&state.home, &id).map_err(|e| e.to_string())?;
    let seed = open_seed(&state, &passphrase)?;
    devices::renew(&state.home, &seed, &mine, now_ms()).map_err(|e| e.to_string())?;
    renew_soon(&state, &seed);
    reload_identities(&state);
    Ok(())
}

/// What a pasted pair code would pair, before you say yes (SPEC §4.4).
#[tauri::command]
pub async fn preview_pair(state: State<'_, AppState>, code: String) -> Reply<PairPreview> {
    pairing::preview(&state.home, &code).map_err(|e| e.to_string())
}

/// Let the browser in a pair code post as you in its journal for 30 days,
/// and send the cert out at once.
#[tauri::command]
pub async fn pair_browser(
    state: State<'_, AppState>,
    code: String,
    passphrase: String,
) -> Reply<()> {
    let passphrase = Zeroizing::new(passphrase);
    let journal = pairing::preview(&state.home, &code)
        .map_err(|e| e.to_string())?
        .journal;
    let seed = open_seed(&state, &passphrase)?;
    pairing::pair(&state.home, &seed, &code, now_ms()).map_err(|e| e.to_string())?;
    renew_soon(&state, &seed);
    reload_identities(&state);
    if let Some(server) = state.server().as_ref() {
        server.node().sync_soon(&journal);
    }
    Ok(())
}

/// Turn off one of your devices here: it can't sign anything new, and
/// what it wrote so far stays (SPEC §4.5). False if sync isn't running,
/// so nobody else can hear about it yet.
#[tauri::command]
pub async fn turn_off_device(
    state: State<'_, AppState>,
    cert: String,
    passphrase: String,
) -> Reply<bool> {
    state.wait_ready().await;
    let passphrase = Zeroizing::new(passphrase);
    let cert = crate::commands::parse_id(&cert)?;
    let id = open_id(&state)?;
    let mine = journals::me_in(&state.home, &id).map_err(|e| e.to_string())?;
    let device = turn_off::device_of(&state.home, &mine, &cert).map_err(|e| e.to_string())?;
    let seed = open_seed(&state, &passphrase)?;
    let open = open_journals(&state);
    let cut =
        turn_off::cut_everywhere(&state.home, &mine, &device, &open).map_err(|e| e.to_string())?;
    turn_off::turn_off(&state.home, &seed, &mine, &device.key, cut).map_err(|e| e.to_string())?;
    renew_soon(&state, &seed);
    reload_identities(&state);
    let server = state.server();
    let Some(server) = server.as_ref() else {
        return Ok(false);
    };
    for (journal, _) in open.iter().filter(|(id, _)| device.covers(id)) {
        server.node().sync_soon(journal);
    }
    Ok(true)
}

/// The journals open here, sync running or not. Ones put away are not.
pub(crate) fn open_journals(state: &AppState) -> Vec<(Id, Shared)> {
    let served = served_by(state.server().as_ref());
    with_opened(state, served)
}

pub(crate) fn served_by(server: Option<&Server>) -> Vec<(Id, Shared)> {
    let Some(server) = server else {
        return Vec::new();
    };
    let all = server.served().iter();
    all.map(|s| (s.id, s.local.clone())).collect()
}

/// With no sync, the journal on screen is open on its own.
pub(crate) fn with_opened(state: &AppState, mut found: Vec<(Id, Shared)>) -> Vec<(Id, Shared)> {
    if let Some(opened) = state.slot().as_ref()
        && !found.iter().any(|(id, _)| *id == opened.id)
    {
        found.push((opened.id, opened.local.clone()));
    }
    found
}

#[tauri::command]
pub async fn change_passphrase(state: State<'_, AppState>, old: String, new: String) -> Reply<()> {
    let (old, new) = (Zeroizing::new(old), Zeroizing::new(new));
    needs_seed(&state)?;
    let seed = seed_store::change_passphrase(&state.home, &old, &new).map_err(|e| e.to_string())?;
    renew_soon(&state, &seed);
    Ok(())
}

/// While the seed is open anyway, renew your certs that expire soon, so
/// a device never stops working (SPEC §4.4). Never fails what you asked
/// for: a problem here is only logged.
pub fn renew_soon(state: &AppState, seed: &Seed) {
    match devices::renew_due(&state.home, seed, now_ms()) {
        Ok(renewed) if !renewed.is_empty() => reload_identities(state),
        Ok(_) => {}
        Err(error) => eprintln!("could not renew device certs: {error}"),
    }
}

/// Identity logs changed here: every journal must see the new entries, and
/// sync must offer them to peers. Don't hold the slot when calling this.
pub fn reload_identities(state: &AppState) {
    reload(&open_journals(state));
}

pub(crate) fn reload(open: &[(Id, Shared)]) {
    for (_, shared) in open {
        let Ok(mut local) = shared.lock() else {
            continue;
        };
        match local.identity_store.load_all() {
            Ok(identities) => {
                local.identities = identities;
                local.store.profile_changed();
            }
            Err(error) => eprintln!("could not reload identities: {error}"),
        }
    }
}

pub(crate) fn open_seed(state: &AppState, passphrase: &str) -> Reply<Seed> {
    needs_seed(state)?;
    seed_store::unseal(&state.home, passphrase).map_err(|e| e.to_string())
}

fn open_id(state: &AppState) -> Reply<Id> {
    state
        .slot()
        .as_ref()
        .map(|opened| opened.id)
        .ok_or_else(|| "no journal is open".to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use journal_daemon::Home;
    use journal_daemon::settings::Settings;
    use journal_sync::peers::KnownPeers;

    use super::*;
    use crate::state::Opened;

    #[test]
    fn with_no_sync_the_journal_on_screen_still_counts_as_open() {
        let name = format!("journal-app-test-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let home = Home::at(dir.clone());
        home.make_folders().unwrap();
        let seed = Seed::from_bytes([7; 32]);
        let open = journals::create(&home, &seed, "Club", false).unwrap();
        let id = open.store.id();
        let state = AppState::new(home.clone());
        assert!(open_journals(&state).is_empty());
        *state.slot() = Some(Opened {
            id,
            folder: journals::folder_for(&home, &id),
            local: journals::share(&home, open, KnownPeers::new()).unwrap(),
            settings: Settings::default(),
            people: None,
        });
        let found: Vec<Id> = open_journals(&state).iter().map(|(id, _)| *id).collect();
        // It hears of a change to your identity too.
        let mine = journals::me_in(&home, &id).unwrap();
        journal_daemon::me::set_profile(&home, &seed, &mine, Some("Sam"), None).unwrap();
        reload_identities(&state);
        let named = {
            let slot = state.slot();
            let local = slot.as_ref().unwrap().local().unwrap();
            local.identities[&mine.id].profile.is_some()
        };
        assert!(named);
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(found, [id]);
    }
}
