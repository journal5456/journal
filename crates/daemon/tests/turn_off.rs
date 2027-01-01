// Test helpers may panic; that is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Turning off a paired browser (SPEC §4.4, §4.5).

use journal_core::cbor::Value;
use journal_core::identity::IdentityFacts;
use journal_core::journal::{JournalFacts, PostRights};
use journal_core::registry::topic_words_key;
use journal_core::{Id, SecretKey, Seed};
use journal_daemon::error::DaemonError;
use journal_daemon::hex::{id_to_hex, to_hex};
use journal_daemon::journals::{self, OpenJournal};
use journal_daemon::sign::now_ms;
use journal_daemon::turn_off::{cut_everywhere, device_of, last_entries, turn_off};
use journal_daemon::write::{Writer, write_entry};
use journal_daemon::{Home, content, devices, pairing, put_away};
use journal_sync::peers::KnownPeers;

struct Setup {
    _dir: tempfile::TempDir,
    home: Home,
    seed: Seed,
    topic: Id,
    browser: SecretKey,
}

/// A journal with a topic, and a browser paired with it.
fn paired() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().to_path_buf());
    home.make_folders().unwrap();
    let seed = Seed::from_bytes([7; 32]);
    let mut open = journals::create(&home, &seed, "Test", false).unwrap();
    let topic = make_topic(&mut open);
    let browser = SecretKey::from_bytes(&[1; 32]);
    let code = format!(
        "jrnl-pair:{}?key={}&site=x",
        id_to_hex(&open.store.id()),
        to_hex(browser.public_key().as_bytes())
    );
    pairing::pair(&home, &seed, &code, now_ms()).unwrap();
    Setup {
        _dir: dir,
        home,
        seed,
        topic,
        browser,
    }
}

fn make_topic(open: &mut OpenJournal) -> Id {
    let words = Value::Map(vec![
        (
            Value::Uint(topic_words_key::TITLE),
            Value::Text("Talk".into()),
        ),
        (
            Value::Uint(topic_words_key::DESCRIPTION),
            Value::Text(String::new()),
        ),
        (Value::Uint(topic_words_key::ORDER), Value::Uint(0)),
    ]);
    let facts = JournalFacts::TopicCreate {
        post_rights: PostRights::Members,
    };
    write_entry(open, &facts, Some(words)).unwrap()
}

/// Open the journal again, so it reads the identity log as it is now.
fn reopen(setup: &Setup) -> OpenJournal {
    journals::open(&setup.home, "Test").unwrap()
}

fn browser_posts(setup: &Setup, open: &mut OpenJournal, title: &str) -> Result<Id, DaemonError> {
    let mut writer = Writer::new(
        &mut open.store,
        &open.identities,
        open.me.id,
        &setup.browser,
    );
    content::post(&mut writer, &setup.topic, title, "words", &[])
}

fn browser_cert(setup: &Setup, open: &OpenJournal) -> Id {
    let found = devices::devices(&setup.home, &open.me).unwrap();
    found.iter().find(|d| d.kind == "web").unwrap().cert
}

fn counts(open: &OpenJournal, id: &Id) -> bool {
    open.store.state().accepted.contains_key(id)
}

#[test]
fn what_it_wrote_stays_and_what_comes_after_is_void() {
    let setup = paired();
    let mut open = reopen(&setup);
    let first = browser_posts(&setup, &mut open, "one").unwrap();
    let second = browser_posts(&setup, &mut open, "two").unwrap();
    let key = setup.browser.public_key();
    let cut = last_entries(&open.store, &open.me.id, &key);
    assert_eq!(cut, [second]);

    // Written after the cut, before the revoke reached this journal.
    let unseen = browser_posts(&setup, &mut open, "three").unwrap();
    let device = device_of(&setup.home, &open.me, &browser_cert(&setup, &open)).unwrap();
    assert_eq!(device.key, key);
    assert_eq!(device.journals, Some(vec![open.store.id()]));
    turn_off(&setup.home, &setup.seed, &open.me, &key, cut).unwrap();
    drop(open);

    let mut open = reopen(&setup);
    assert!(counts(&open, &first) && counts(&open, &second));
    assert!(!counts(&open, &unseen), "past the cut");
    assert!(browser_posts(&setup, &mut open, "four").is_err());
    let found = devices::devices(&setup.home, &open.me).unwrap();
    assert!(found.iter().any(|d| d.kind == "web" && d.revoked));
}

#[test]
fn a_browser_that_never_wrote_can_write_nothing() {
    let setup = paired();
    let mut open = reopen(&setup);
    let key = setup.browser.public_key();
    let cut = last_entries(&open.store, &open.me.id, &key);
    assert!(cut.is_empty());
    let unseen = browser_posts(&setup, &mut open, "sneaky").unwrap();
    turn_off(&setup.home, &setup.seed, &open.me, &key, cut).unwrap();
    drop(open);
    let open = reopen(&setup);
    assert!(!counts(&open, &unseen));
}

#[test]
fn this_computer_cannot_be_turned_off_here() {
    let setup = paired();
    let open = reopen(&setup);
    let found = devices::devices(&setup.home, &open.me).unwrap();
    let this = found.iter().find(|d| d.this_device).unwrap();
    assert!(matches!(
        device_of(&setup.home, &open.me, &this.cert),
        Err(DaemonError::CantTurnOffThisDevice)
    ));
    let mine = open.me.device.public_key();
    assert!(matches!(
        turn_off(&setup.home, &setup.seed, &open.me, &mine, Vec::new()),
        Err(DaemonError::CantTurnOffThisDevice)
    ));
}

#[test]
fn turning_off_twice_says_it_is_already_off() {
    let setup = paired();
    let open = reopen(&setup);
    let key = setup.browser.public_key();
    turn_off(&setup.home, &setup.seed, &open.me, &key, Vec::new()).unwrap();
    assert!(matches!(
        turn_off(&setup.home, &setup.seed, &open.me, &key, Vec::new()),
        Err(DaemonError::NoSuchDevice)
    ));
    assert!(matches!(
        device_of(&setup.home, &open.me, &Id::hash_of(b"no such cert")),
        Err(DaemonError::NoSuchDevice)
    ));
}

#[test]
fn every_live_cert_of_the_device_is_revoked() {
    let setup = paired();
    let open = reopen(&setup);
    let key = setup.browser.public_key();
    let (_, state) = devices::read_log(&setup.home, &open.me).unwrap();
    let mut second = state.certs[1].cert.clone();
    assert_eq!(second.device_pub, key);
    second.expires += 1000;
    let facts = IdentityFacts::DeviceCert(second);
    devices::add_to_log(&setup.home, &setup.seed, &open.me, &facts).unwrap();

    let made = turn_off(&setup.home, &setup.seed, &open.me, &key, Vec::new()).unwrap();
    assert_eq!(made.len(), 2, "two certs, two revokes");
    drop(open);
    let mut open = reopen(&setup);
    assert!(browser_posts(&setup, &mut open, "with the other cert").is_err());
}

#[test]
fn what_it_wrote_in_a_put_away_journal_stays() {
    let setup = paired();
    let mut open = reopen(&setup);
    let post = browser_posts(&setup, &mut open, "one").unwrap();
    let device = device_of(&setup.home, &open.me, &browser_cert(&setup, &open)).unwrap();
    let journal = open.store.id();
    let me = journals::me_in(&setup.home, &journal).unwrap();
    drop(open);
    put_away::put_away(&setup.home, &journal).unwrap();

    let cut = cut_everywhere(&setup.home, &me, &device, &[]).unwrap();
    assert_eq!(cut, [post]);
    turn_off(&setup.home, &setup.seed, &me, &device.key, cut).unwrap();
    assert!(counts(&reopen(&setup), &post));
}

#[test]
fn an_open_journal_is_read_where_it_is_open() {
    let setup = paired();
    let mut open = reopen(&setup);
    let post = browser_posts(&setup, &mut open, "one").unwrap();
    let device = device_of(&setup.home, &open.me, &browser_cert(&setup, &open)).unwrap();
    let journal = open.store.id();
    let me = journals::me_in(&setup.home, &journal).unwrap();
    let shared = journals::share(&setup.home, open, KnownPeers::new()).unwrap();
    let cut = cut_everywhere(&setup.home, &me, &device, &[(journal, shared)]).unwrap();
    assert_eq!(cut, [post]);
}

#[test]
fn journals_of_your_other_identities_are_left_alone() {
    let setup = paired();
    let other = journals::create(&setup.home, &setup.seed, "Other", false).unwrap();
    let other_id = other.store.id();
    drop(other);
    let open = reopen(&setup);
    let mut device = device_of(&setup.home, &open.me, &browser_cert(&setup, &open)).unwrap();
    device.journals = None;
    let me = journals::me_in(&setup.home, &open.store.id()).unwrap();
    drop(open);
    // Broken, so opening it would fail.
    let folder = journals::folder_for(&setup.home, &other_id);
    std::fs::write(folder.join("journal.jrnl"), "broken").unwrap();
    assert!(cut_everywhere(&setup.home, &me, &device, &[]).is_ok());
}

#[test]
fn a_journal_that_will_not_open_stops_it() {
    let setup = paired();
    let open = reopen(&setup);
    let device = device_of(&setup.home, &open.me, &browser_cert(&setup, &open)).unwrap();
    let journal = open.store.id();
    let me = journals::me_in(&setup.home, &journal).unwrap();
    drop(open);
    let folder = journals::folder_for(&setup.home, &journal);
    std::fs::write(folder.join("journal.jrnl"), "broken").unwrap();
    let error = cut_everywhere(&setup.home, &me, &device, &[]).unwrap_err();
    assert!(error.to_string().contains("'Test'"), "{error}");
}

#[test]
fn a_join_that_stopped_halfway_does_not_stop_it() {
    let setup = paired();
    let mut open = reopen(&setup);
    let post = browser_posts(&setup, &mut open, "one").unwrap();
    let mut device = device_of(&setup.home, &open.me, &browser_cert(&setup, &open)).unwrap();
    device.journals = None;
    let me = journals::me_in(&setup.home, &open.store.id()).unwrap();
    drop(open);
    // Its folder is there, but not yet who you are in it.
    let half = journals::folder_for(&setup.home, &Id::hash_of(b"half joined"));
    std::fs::create_dir(half).unwrap();
    assert_eq!(
        cut_everywhere(&setup.home, &me, &device, &[]).unwrap(),
        [post]
    );
}
