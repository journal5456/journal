// Test helpers may panic; that is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Linking, then fetching the journals and posting (SPEC §4.4).

use std::net::SocketAddr;
use std::path::Path;

use journal_core::journal::PostRights;
use journal_core::{Id, Seed};
use journal_daemon::journals::folder_for;
use journal_daemon::linking::fetch::{arrived, fetch_waiting, waiting};
use journal_daemon::linking::main_side::{JournalToLink, link};
use journal_daemon::linking::new_side::{make_request, take_answer};
use journal_daemon::links::{peers_link, read_link};
use journal_daemon::peer::Via;
use journal_daemon::server::Server;
use journal_daemon::sign::now_ms;
use journal_daemon::write::writer_for;
use journal_daemon::{DaemonError, Home, Network, PeerAddr, content, journals, read, topics};

fn seed() -> Seed {
    Seed::from_bytes([7; 32])
}

fn home(dir: &Path, name: &str) -> Home {
    let home = Home::at(dir.join(name));
    home.make_folders().unwrap();
    home
}

async fn start(home: &Home) -> Server {
    let server = Server::start(home, Network::Lan { port: 0 }).await.unwrap();
    assert!(server.problems.is_empty(), "{:?}", server.problems);
    server
}

fn peer_of(server: &Server) -> PeerAddr {
    let addresses = server.node().addresses();
    PeerAddr {
        id: server.node().id(),
        addr: addresses.into_iter().find(SocketAddr::is_ipv4),
    }
}

fn via(server: &Server) -> Option<Via> {
    Some(Via::Peer(peer_of(server)))
}

/// Found a journal with one topic on the main computer.
fn founded(home: &Home, private: bool) -> Id {
    let mut open = journals::create(home, &seed(), "Club", private).unwrap();
    topics::create_topic(&mut open.writer(), "Talk", "", PostRights::Members).unwrap();
    open.store.id()
}

/// The link names `peer` as the one to fetch from.
fn item(home: &Home, id: &Id, peer: &PeerAddr) -> JournalToLink {
    let open = journals::open(home, &journal_daemon::hex::digest_hex(id)).unwrap();
    JournalToLink {
        name: "Club".to_string(),
        link: peers_link(&open.store, &[peer.id]),
    }
}

fn post(server: &Server, id: &Id, title: &str) -> Result<Id, DaemonError> {
    let shared = server.journal(id).unwrap();
    let mut local = shared.lock().unwrap();
    let topic = read::topics(&local.store).unwrap()[0].id;
    let mut writer = writer_for(&mut local).unwrap();
    content::post(&mut writer, &topic, title, "words", &[])
}

/// Who wrote this entry, if it counts here.
fn author(server: &Server, id: &Id, entry: &Id) -> Option<Id> {
    let shared = server.journal(id).unwrap();
    let local = shared.lock().unwrap();
    local.store.state().accepted.get(entry).map(|e| e.author)
}

async fn sync(from: &Server, to: &Server, id: &Id) {
    let shared = from.journal(id).unwrap();
    from.node().sync_once(&shared, &peer_of(to)).await.unwrap();
}

/// One machine with two systems: when one runs, the other is off. Only a
/// site that follows the journal is always on.
#[tokio::test(flavor = "multi_thread")]
async fn two_computers_never_on_together_are_one_person() {
    let dir = tempfile::tempdir().unwrap();
    let (linux, windows) = (home(dir.path(), "linux"), home(dir.path(), "windows"));
    let site_home = home(dir.path(), "site");
    let id = founded(&linux, false);

    let on_linux = start(&linux).await;
    let mut site = start(&site_home).await;
    let first = post(&on_linux, &id, "from linux").unwrap();
    let to_linux = {
        let shared = on_linux.journal(&id).unwrap();
        let local = shared.lock().unwrap();
        read_link(&peers_link(&local.store, &[on_linux.node().id()])).unwrap()
    };
    site.follow(&site_home, &to_linux, via(&on_linux))
        .await
        .unwrap();
    on_linux.close(&linux).await.unwrap();

    // Windows asks, Linux answers, Windows takes it in.
    let request = make_request(&windows).unwrap();
    let items = [item(&linux, &id, &peer_of(&site))];
    let answer = link(&linux, &seed(), &request, "windows", &items, now_ms()).unwrap();
    assert_eq!(take_answer(&windows, &answer).unwrap().waiting, 1);

    let mut on_windows = start(&windows).await;
    // An earlier try was cut off: its folder is there, but not whole.
    let half = folder_for(&windows, &id);
    std::fs::create_dir(&half).unwrap();
    std::fs::write(half.join("junk"), "half").unwrap();
    let next = waiting(&windows).unwrap().remove(0);
    fetch_waiting(&windows, &next, via(&site), on_windows.node().dialer())
        .await
        .unwrap();
    assert_eq!(waiting(&windows).unwrap().len(), 1, "until it is open");
    arrived(&windows, &id).unwrap();
    assert!(waiting(&windows).unwrap().is_empty());
    assert!(!half.join("junk").exists());
    let known = journal_daemon::known_peers::load(&windows, &id).unwrap();
    assert!(known.all().iter().any(|p| p.id == site.node().id()));
    on_windows.add(&windows, &id, "Club").await.unwrap();
    let second = post(&on_windows, &id, "from windows").unwrap();
    sync(&on_windows, &site, &id).await;
    on_windows.close(&windows).await.unwrap();

    let on_linux = start(&linux).await;
    sync(&on_linux, &site, &id).await;
    let me = journals::me_in(&linux, &id).unwrap().id;
    assert_eq!(author(&on_linux, &id, &first), Some(me));
    assert_eq!(author(&on_linux, &id, &second), Some(me));
    on_linux.close(&linux).await.unwrap();
    site.close(&site_home).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linked_computer_gets_a_private_journal_but_cannot_run_it() {
    let dir = tempfile::tempdir().unwrap();
    let (main, new) = (home(dir.path(), "main"), home(dir.path(), "new"));
    let id = founded(&main, true);
    let request = make_request(&new).unwrap();
    let node = journal_daemon::node_id(&journal_daemon::node_key::node_key(&main).unwrap());
    let items = [item(
        &main,
        &id,
        &PeerAddr {
            id: node,
            addr: None,
        },
    )];
    let answer = link(&main, &seed(), &request, "laptop", &items, now_ms()).unwrap();
    take_answer(&new, &answer).unwrap();

    let on_main = start(&main).await;
    let mut on_new = start(&new).await;
    let next = waiting(&new).unwrap().remove(0);
    fetch_waiting(&new, &next, via(&on_main), on_new.node().dialer())
        .await
        .unwrap();
    on_new.add(&new, &id, "Club").await.unwrap();
    post(&on_new, &id, "hello").unwrap();

    let shared = on_new.journal(&id).unwrap();
    let made = {
        let mut local = shared.lock().unwrap();
        let mut writer = writer_for(&mut local).unwrap();
        topics::create_topic(&mut writer, "Mine", "", PostRights::Members)
    };
    assert!(matches!(made, Err(DaemonError::Refused(_))), "{made:?}");
    on_new.close(&new).await.unwrap();
    on_main.close(&main).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_journal_nobody_answers_for_keeps_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let (main, new) = (home(dir.path(), "main"), home(dir.path(), "new"));
    let id = founded(&main, false);
    let gone = start(&home(dir.path(), "gone")).await;
    let peer = peer_of(&gone);
    gone.close(&home(dir.path(), "gone")).await.unwrap();

    let request = make_request(&new).unwrap();
    let items = [item(&main, &id, &peer)];
    let answer = link(&main, &seed(), &request, "laptop", &items, now_ms()).unwrap();
    take_answer(&new, &answer).unwrap();
    let on_new = start(&new).await;
    let next = waiting(&new).unwrap().remove(0);
    // No address and nobody to look it up with: this fails at once.
    let fetched = fetch_waiting(&new, &next, None, on_new.node().dialer()).await;
    assert!(
        matches!(fetched, Err(DaemonError::Network(_))),
        "{fetched:?}"
    );
    assert_eq!(waiting(&new).unwrap(), [next]);
    assert!(!folder_for(&new, &id).exists());
    on_new.close(&new).await.unwrap();
}
