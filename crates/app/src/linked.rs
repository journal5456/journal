//! The new computer's side of linking (SPEC §4.4): save a request, open
//! the answer, and fetch its journals, trying again until each is here.
//! Listed in build.rs and capabilities/main.json.

use std::time::Duration;

use journal_core::Id;
use journal_core::display::{Sigil, proquint_name, sigil};
use journal_daemon::hex::id_to_hex;
use journal_daemon::linking::fetch::{Waiting, arrived, fetch_waiting, waiting};
use journal_daemon::linking::files::{MAX_ANSWER_BYTES, load_file, request_id};
use journal_daemon::linking::new_side::{is_linked, make_request, start_over, take_answer};
use journal_daemon::linking::places::{
    ANSWER_ENDING, REQUEST_ENDING, find_file, save_in, typed_folder,
};
use journal_daemon::seed_store::{self, SeedState};
use journal_daemon::server::Server;
use journal_daemon::{DaemonError, Dialer, Home, journals, json};
use journal_sync::net::Shared;
use journal_sync::session::Me;
use serde::Serialize;
use tauri::{Emitter, Manager, State};
use tokio::task::JoinSet;

use crate::devices::{reload, reload_identities, served_by, with_opened};
use crate::join::serve;
use crate::state::AppState;

type Reply<T> = Result<T, String>;

/// The page hears this, with the journal's name, when one arrives. The
/// name is empty when a round of tries ended with none.
const LINKED: &str = "linked-journals";

/// How often to try again for journals nobody sent us yet.
const TRY_EVERY: Duration = Duration::from_secs(60);

/// Fetch this many at once, so one silent peer doesn't hold up the rest.
const AT_ONCE: usize = 4;

/// This computer's request, to check against the main computer.
#[derive(Serialize)]
pub struct MyRequest {
    pub key_name: String,
    #[serde(serialize_with = "json::sigil")]
    pub key_sigil: Sigil,
}

/// A journal still on its way.
#[derive(Serialize)]
pub struct WaitingOut {
    pub id: String,
    pub name: String,
    /// What went wrong on the last try, if there was one.
    pub why: Option<String>,
}

/// This needs the seed. Say how to get on if it isn't here, or isn't
/// locked yet.
pub fn needs_seed(state: &AppState) -> Reply<()> {
    if seed_store::seed_state(&state.home) == SeedState::Sealed {
        return Ok(());
    }
    main_only(state)?;
    Err("lock your seed with a passphrase first".to_string())
}

/// Big steps are only for your main computer (SPEC §4.4): starting,
/// joining, forking, or archiving a journal, and anything with a seed.
pub fn main_only(state: &AppState) -> Reply<()> {
    if is_linked(&state.home) {
        return Err("this is a linked computer; please do this on your main computer".to_string());
    }
    Ok(())
}

/// This computer's link request. The same one until it is used.
#[tauri::command]
pub async fn link_request(state: State<'_, AppState>) -> Reply<MyRequest> {
    make_request(&state.home).map(|b| shown(&b)).map_err(text)
}

/// Drop that request and make a new one.
#[tauri::command]
pub async fn start_link_over(state: State<'_, AppState>) -> Reply<MyRequest> {
    start_over(&state.home).map(|b| shown(&b)).map_err(text)
}

/// Save the request in this folder. Returns the file.
#[tauri::command]
pub async fn save_link_request(state: State<'_, AppState>, folder: String) -> Reply<String> {
    let folder = typed_folder(&folder).map_err(text)?;
    let bytes = make_request(&state.home).map_err(text)?;
    let file = save_in(&folder, &request_id(&bytes), REQUEST_ENDING, &bytes).map_err(text)?;
    Ok(file.display().to_string())
}

fn shown(request: &[u8]) -> MyRequest {
    let id = request_id(request);
    MyRequest {
        key_name: proquint_name(&id),
        key_sigil: sigil(&id),
    }
}

/// Take in the answer, and start fetching its journals. Returns how many
/// are on their way.
#[tauri::command]
pub async fn open_link_answer(state: State<'_, AppState>, path: String) -> Reply<usize> {
    take_in(&state, &path).await
}

async fn take_in(state: &AppState, path: &str) -> Reply<usize> {
    let file = find_file(path, ANSWER_ENDING).map_err(text)?;
    let bytes = load_file(&file, MAX_ANSWER_BYTES).map_err(text)?;
    // Hold the server throughout, so no journal is missed.
    let mut server = state.take_server().await;
    let taken = take_answer(&state.home, &bytes).map_err(text);
    let closed = match &taken {
        Ok(taken) => {
            let open = with_opened(state, served_by(server.as_ref()));
            use_new_keys(state, &open);
            reload(&open);
            close_all(state, server.as_mut(), &taken.joined)
        }
        Err(_) => Ok(()),
    };
    state.set_server(server);
    let taken = taken?;
    // One that fails must not stop the others.
    let mut done = closed;
    for id in &taken.joined {
        done = done.and(serve(state, id).await);
    }
    state.fetch_soon.notify_one();
    done.map(|()| taken.waiting)
}

/// The journals still on their way.
#[tauri::command]
pub async fn link_waiting(state: State<'_, AppState>) -> Reply<Vec<WaitingOut>> {
    let problems = state.fetch_problems();
    let all = waiting(&state.home).map_err(text)?;
    Ok(all
        .into_iter()
        .filter_map(|item| {
            let id = item.journal()?;
            Some(WaitingOut {
                id: id_to_hex(&id),
                why: problems.get(&id).cloned(),
                name: item.name,
            })
        })
        .collect())
}

/// A computer linked again has new keys. Open journals hold the old ones.
fn use_new_keys(state: &AppState, open: &[(Id, Shared)]) {
    for (id, shared) in open {
        let Ok(mine) = journals::me_in(&state.home, id) else {
            continue;
        };
        let Ok(mut local) = shared.lock() else {
            continue;
        };
        // None is a journal we only followed: see `close_all`.
        if local.me.is_some() {
            local.me = Some(Me {
                identity: mine.id,
                device: mine.device,
            });
        }
    }
}

/// We only followed these, and now we are in them: close them, so they
/// open again as yours. Returns the first problem, after trying them all.
fn close_all(state: &AppState, mut server: Option<&mut Server>, ids: &[Id]) -> Reply<()> {
    let mut done = Ok(());
    for id in ids {
        let mut slot = state.slot();
        if slot.as_ref().is_some_and(|opened| opened.id == *id) {
            state.alerts.stop_watching(id);
            *slot = None;
        }
        drop(slot);
        if let Some(server) = server.as_deref_mut() {
            done = done.and(server.remove(&state.home, id).map_err(text));
        }
    }
    done
}

/// For as long as the app runs, fetch journals still on their way.
pub async fn keep_fetching(app: tauri::AppHandle) {
    let state = app.state::<AppState>();
    state.wait_ready().await;
    loop {
        let all = waiting(&state.home).unwrap_or_else(|error| {
            eprintln!("could not read the journals to fetch: {error}");
            Vec::new()
        });
        if !all.is_empty() {
            // If the page is gone, there is no one to tell.
            let tell = |name: &str| drop(app.emit(LINKED, name));
            fetch_all(&state, all, &tell).await;
            tell("");
        }
        // Either way, look again.
        let _ = tokio::time::timeout(TRY_EVERY, state.fetch_soon.notified()).await;
    }
}

/// Try each once, a few at a time. `tell` hears the name of each that
/// arrives.
async fn fetch_all(state: &AppState, all: Vec<Waiting>, tell: &(dyn Fn(&str) + Sync)) {
    let mut left = all.into_iter();
    let mut running = JoinSet::new();
    loop {
        while running.len() < AT_ONCE
            && let Some(item) = left.next()
        {
            let dialer = state.server().as_ref().map(|s| s.node().dialer().clone());
            running.spawn(fetch_one(state.home.clone(), item, dialer));
        }
        let Some(done) = running.join_next().await else {
            return;
        };
        match done {
            Ok((item, result)) => {
                if finish(state, &item, result).await {
                    tell(&item.name);
                }
            }
            Err(error) => eprintln!("a fetch stopped: {error}"),
        }
    }
}

async fn fetch_one(
    home: Home,
    item: Waiting,
    dialer: Option<Dialer>,
) -> (Waiting, Result<(), DaemonError>) {
    let result = match dialer {
        Some(dialer) => fetch_waiting(&home, &item, None, &dialer).await,
        None => Err(DaemonError::Network("sync isn't running".to_string())),
    };
    (item, result)
}

/// Serve it, or note what went wrong. True if it is here now.
async fn finish(state: &AppState, item: &Waiting, result: Result<(), DaemonError>) -> bool {
    let Some(id) = item.journal() else {
        return false;
    };
    let served = match result {
        Ok(()) => open_arrived(state, &id).await,
        Err(error) => Err(error.to_string()),
    };
    match served {
        Ok(()) => {
            state.fetch_problems().remove(&id);
            reload_identities(state);
            true
        }
        Err(why) => {
            state.fetch_problems().insert(id, why);
            false
        }
    }
}

/// Serve it first: if that fails, it stays on the list for the next try.
async fn open_arrived(state: &AppState, id: &Id) -> Reply<()> {
    serve(state, id).await?;
    arrived(&state.home, id).map_err(text)
}

/// Is this journal still being fetched? Its folder is there from early on,
/// but it can't be opened yet. With sync off nothing is fetching, and what
/// is here may be opened.
pub fn on_its_way(state: &AppState, waiting: &[Waiting], id: &Id) -> bool {
    if !waiting.iter().any(|item| item.journal() == Some(*id)) {
        return false;
    }
    match state.server().as_ref() {
        Some(server) => server.journal(id).is_none(),
        None => !state.is_ready(),
    }
}

fn text(error: DaemonError) -> String {
    error.to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use journal_core::Seed;
    use journal_daemon::Network;
    use journal_daemon::linking::main_side;
    use journal_daemon::seed_store::Cost;
    use journal_daemon::sign::now_ms;
    use journal_daemon::turn_off;

    use super::*;
    use crate::linking::{AnswerPlan, save_answer};

    const PASS: &str = "a long passphrase";
    const QUICK: Cost = Cost {
        memory_kib: 8,
        passes: 1,
        lanes: 1,
    };

    /// A main computer with one journal, a new one, and a USB stick.
    struct Desk {
        dir: PathBuf,
        stick: PathBuf,
        main: AppState,
        new: AppState,
        id: Id,
    }

    async fn running(home: Home) -> AppState {
        let state = AppState::new(home);
        let server = Server::start(&state.home, Network::Lan { port: 0 }).await;
        state.set_server(Some(server.unwrap()));
        state
    }

    async fn desk(name: &str) -> Desk {
        let dir = std::env::temp_dir().join(format!("journal-{name}-{}", std::process::id()));
        let stick = dir.join("stick");
        std::fs::create_dir_all(&stick).unwrap();
        let main = Home::at(dir.join("main"));
        main.make_folders().unwrap();
        let seed = Seed::from_bytes([7; 32]);
        seed_store::seal_with(&main, &seed, PASS, QUICK).unwrap();
        let id = journals::create(&main, &seed, "Club", false)
            .unwrap()
            .store
            .id();
        Desk {
            main: running(main).await,
            new: running(Home::at(dir.join("new"))).await,
            dir,
            stick,
            id,
        }
    }

    impl Desk {
        fn plan(&self) -> AnswerPlan {
            AnswerPlan {
                journals: vec![id_to_hex(&self.id)],
                folder: self.stick.display().to_string(),
            }
        }

        /// The main computer answers the new one's request.
        async fn answer(&self) -> String {
            let request = make_request(&self.new.home).unwrap();
            let id = request_id(&request);
            let sign = |seed: &Seed, items: &[main_side::JournalToLink]| {
                main_side::link(&self.main.home, seed, &request, "laptop", items, now_ms())
            };
            let plan = self.plan();
            let out = save_answer(&self.main, &id, &plan, PASS, sign).await;
            out.unwrap()
        }

        /// Tell the new computer where the main one is, as the internet's
        /// lookup would.
        fn can_reach_main(&self) {
            let server = self.main.server();
            let main = server.as_ref().unwrap().node();
            let addr = main.addresses().into_iter().find(|a| a.is_ipv4());
            let peer = journal_daemon::PeerAddr {
                id: main.id(),
                addr,
            };
            let server = self.new.server();
            server.as_ref().unwrap().node().learn(&peer).unwrap();
        }

        /// One round of fetching. Returns the names that arrived.
        async fn fetch(&self) -> Vec<String> {
            let names = Mutex::new(Vec::new());
            let all = waiting(&self.new.home).unwrap();
            let tell = |name: &str| names.lock().unwrap().push(name.to_string());
            fetch_all(&self.new, all, &tell).await;
            names.into_inner().unwrap()
        }

        /// The key the new computer's open copy signs with.
        fn open_key(&self) -> journal_core::PublicKey {
            let shared = self.new.server().as_ref().unwrap().journal(&self.id);
            let shared = shared.unwrap();
            let local = shared.lock().unwrap();
            local.me.as_ref().unwrap().device.public_key()
        }

        async fn close(self) {
            for state in [&self.main, &self.new] {
                let server = state.take_server().await.unwrap();
                server.close(&state.home).await.unwrap();
            }
            std::fs::remove_dir_all(&self.dir).unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_computer_gets_its_journals_from_a_peer() {
        let desk = desk("peer").await;
        assert!(needs_seed(&desk.main).is_ok());
        desk.answer().await;
        desk.can_reach_main();
        // Typing the folder is enough.
        let count = take_in(&desk.new, &desk.stick.display().to_string()).await;
        assert_eq!(count.unwrap(), 1);
        // Its folder is there before it can be opened.
        let item = waiting(&desk.new.home).unwrap();
        assert!(on_its_way(&desk.new, &item, &desk.id));
        assert_eq!(desk.fetch().await, ["Club"]);
        assert!(!on_its_way(&desk.new, &item, &desk.id));
        assert!(waiting(&desk.new.home).unwrap().is_empty());
        let mine = journals::me_in(&desk.new.home, &desk.id).unwrap();
        assert_eq!(desk.open_key(), mine.device.public_key());

        // It has no seed, and can't get one of its own.
        let why = needs_seed(&desk.new).unwrap_err();
        assert!(why.contains("main computer"), "{why}");
        assert!(main_only(&desk.new).is_err() && main_only(&desk.main).is_ok());
        desk.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_journal_nobody_has_says_why_and_the_app_stays_usable() {
        let desk = desk("nobody").await;
        desk.answer().await;
        take_in(&desk.new, &desk.stick.display().to_string())
            .await
            .unwrap();
        // No address goes with the link, and this network has no lookup.
        let (arrived, busy) = tokio::join!(desk.fetch(), async {
            tokio::task::yield_now().await;
            !desk.new.is_ready()
        });
        assert!(arrived.is_empty());
        assert!(!busy, "fetching must not hold the server");
        assert!(desk.new.fetch_problems().contains_key(&desk.id));
        assert_eq!(waiting(&desk.new.home).unwrap().len(), 1);
        desk.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn linking_again_gives_open_journals_the_new_key() {
        let desk = desk("again").await;
        desk.can_reach_main();
        let first = desk.answer().await;
        take_in(&desk.new, &first).await.unwrap();
        desk.fetch().await;
        let old = desk.open_key();

        turn_off_on(&desk.main, &desk.id, &old);
        let second = desk.answer().await;
        assert_ne!(Path::new(&first), Path::new(&second));
        // Something else has the server just then.
        let server = desk.new.take_server().await;
        let (count, ()) = tokio::join!(take_in(&desk.new, &second), async {
            tokio::task::yield_now().await;
            desk.new.set_server(server);
        });
        assert_eq!(count.unwrap(), 0);
        let new = desk.open_key();
        assert_ne!(new, old);
        let mine = journals::me_in(&desk.new.home, &desk.id).unwrap();
        assert_eq!(new, mine.device.public_key());
        desk.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_journal_that_will_not_open_stays_on_the_list() {
        let desk = desk("stuck").await;
        desk.can_reach_main();
        let answer = desk.answer().await;
        take_in(&desk.new, &answer).await.unwrap();
        let item = waiting(&desk.new.home).unwrap().remove(0);
        let dialer = {
            let server = desk.new.server();
            server.as_ref().unwrap().node().dialer().clone()
        };
        let (item, fetched) = fetch_one(desk.new.home.clone(), item, Some(dialer)).await;
        fetched.unwrap();
        // Another program has it open just now.
        let name = journal_daemon::hex::digest_hex(&desk.id);
        let held = journals::open(&desk.new.home, &name).unwrap();
        assert!(!finish(&desk.new, &item, Ok(())).await);
        assert!(desk.new.fetch_problems().contains_key(&desk.id));
        drop(held);
        assert_eq!(desk.fetch().await, ["Club"], "tried again");
        assert!(waiting(&desk.new.home).unwrap().is_empty());
        desk.close().await;
    }

    /// The new computer follows a journal, before it is linked.
    async fn follow(desk: &Desk, id: &Id) {
        let link = {
            let server = desk.main.server();
            let server = server.as_ref().unwrap();
            let shared = server.journal(id).unwrap();
            let local = shared.lock().unwrap();
            journal_daemon::links::peers_link(&local.store, &[server.node().id()])
        };
        let link = journal_daemon::links::read_link(&link).unwrap();
        let mut server = desk.new.take_server().await.unwrap();
        server.follow(&desk.new.home, &link, None).await.unwrap();
        desk.new.set_server(Some(server));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_journal_that_fails_to_close_does_not_stop_the_others() {
        let desk = desk("two").await;
        desk.can_reach_main();
        let seed = Seed::from_bytes([7; 32]);
        let open = journals::create(&desk.main.home, &seed, "Two", false).unwrap();
        let two = open.store.id();
        drop(open);
        serve(&desk.main, &two).await.unwrap();
        follow(&desk, &desk.id).await;
        follow(&desk, &two).await;

        let request = make_request(&desk.new.home).unwrap();
        let sign = |seed: &Seed, items: &[main_side::JournalToLink]| {
            main_side::link(&desk.main.home, seed, &request, "laptop", items, now_ms())
        };
        let mut plan = desk.plan();
        plan.journals.push(id_to_hex(&two));
        let answer = save_answer(&desk.main, &request_id(&request), &plan, PASS, sign).await;
        // Its peers can't be saved, so the second one won't close.
        let peers = journals::folder_for(&desk.new.home, &two).join("peers");
        std::fs::remove_file(&peers).unwrap();
        std::fs::create_dir(&peers).unwrap();

        assert!(take_in(&desk.new, &answer.unwrap()).await.is_err());
        desk.open_key(); // The first is open again, and ours.
        let woken = desk.new.fetch_soon.notified();
        let woken = tokio::time::timeout(Duration::from_secs(1), woken).await;
        assert!(woken.is_ok());
        std::fs::remove_dir(&peers).unwrap();
        desk.close().await;
    }

    fn turn_off_on(main: &AppState, id: &Id, key: &journal_core::PublicKey) {
        let seed = crate::devices::open_seed(main, PASS).unwrap();
        let mine = journals::me_in(&main.home, id).unwrap();
        turn_off::turn_off(&main.home, &seed, &mine, key, Vec::new()).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_folder_or_passphrase_signs_nothing() {
        let desk = desk("bad").await;
        let id = Id::hash_of(b"request");
        let never = |_: &Seed, _: &[main_side::JournalToLink]| panic!("signed");
        let mut plan = desk.plan();
        assert!(
            save_answer(&desk.main, &id, &plan, "wrong", never)
                .await
                .is_err()
        );
        plan.folder = desk.stick.join("gone").display().to_string();
        assert!(
            save_answer(&desk.main, &id, &plan, PASS, never)
                .await
                .is_err()
        );
        plan = desk.plan();
        plan.journals.clear();
        assert!(
            save_answer(&desk.main, &id, &plan, PASS, never)
                .await
                .is_err()
        );
        desk.close().await;
    }
}
