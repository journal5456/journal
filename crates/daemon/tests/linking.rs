// Test helpers may panic; that is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Linking another computer as the same person (SPEC §4.4), each side on
//! its own. `linking_online.rs` has the journeys over the network.

use std::fs;
use std::path::Path;

use journal_core::identity::{Action, DeviceKind, IdentityFacts};
use journal_core::{Id, PublicKey, Seed};
use journal_daemon::delete_local::{delete_local, sharing_key};
use journal_daemon::devices::{self, may_moderate, read_log};
use journal_daemon::fork::{ForkPlan, fork};
use journal_daemon::hex::digest_hex;
use journal_daemon::journals::folder_for;
use journal_daemon::linking::copies::{note_copies, save_copy};
use journal_daemon::linking::fetch::{take_copy, waiting};
use journal_daemon::linking::files::{read_answer, read_request, request_id};
use journal_daemon::linking::main_side::{JournalToLink, add_journals, computers, link, preview};
use journal_daemon::linking::new_side::{
    has_request, is_linked, make_request, start_over, take_answer,
};
use journal_daemon::links::peers_link;
use journal_daemon::sign::now_ms;
use journal_daemon::turn_off::turn_off;
use journal_daemon::{DaemonError, Home, journals, me};

const LIST: &str = "linked_computers.json";

fn seed() -> Seed {
    Seed::from_bytes([7; 32])
}

fn home(dir: &Path, name: &str) -> Home {
    let home = Home::at(dir.join(name));
    home.make_folders().unwrap();
    home
}

/// Found a journal on the main computer, ready to share.
fn founded(home: &Home, name: &str) -> (Id, JournalToLink) {
    let open = journals::create(home, &seed(), name, false).unwrap();
    let item = JournalToLink {
        name: name.to_string(),
        link: peers_link(&open.store, &[[9; 32]]),
    };
    (open.store.id(), item)
}

struct Setup {
    _dir: tempfile::TempDir,
    main: Home,
    new: Home,
    ids: Vec<Id>,
    items: Vec<JournalToLink>,
    request: Vec<u8>,
}

/// A main computer with two journals, and a new one with its request.
fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let main = home(dir.path(), "main");
    let (ids, items) = ["One", "Two"].iter().map(|n| founded(&main, n)).unzip();
    let new = Home::at(dir.path().join("new"));
    let request = make_request(&new).unwrap();
    Setup {
        _dir: dir,
        main,
        new,
        ids,
        items,
        request,
    }
}

impl Setup {
    fn link(&self, items: &[JournalToLink]) -> Result<Vec<u8>, DaemonError> {
        link(
            &self.main,
            &seed(),
            &self.request,
            "laptop",
            items,
            now_ms(),
        )
    }

    /// Every key certified in the identity used in this journal.
    fn certified(&self, journal: &Id) -> Vec<PublicKey> {
        let me = journals::me_in(&self.main, journal).unwrap();
        let (_, state) = read_log(&self.main, &me).unwrap();
        state.certs.iter().map(|r| r.cert.device_pub).collect()
    }
}

fn link_file(home: &Home) -> String {
    let found = fs::read_dir(home.link_dir())
        .unwrap()
        .map(|item| item.unwrap().path())
        .find(|path| path.extension().is_some_and(|e| e == "keys"))
        .unwrap();
    fs::read_to_string(found).unwrap()
}

#[test]
fn the_new_computer_is_the_same_people_with_its_own_keys() {
    let s = setup();
    let answer = s.link(&s.items).unwrap();
    assert_eq!(take_answer(&s.new, &answer).unwrap().waiting, 2);

    let (main, new) = (me::list(&s.main).unwrap(), me::list(&s.new).unwrap());
    assert_eq!(new.len(), 2);
    for (a, b) in main.iter().zip(&new) {
        assert_eq!((a.branch, a.id), (b.branch, b.id));
        assert_ne!(a.device.public_key(), b.device.public_key());
        let found = devices::devices(&s.new, b).unwrap();
        assert_eq!(found.len(), 2);
        assert!(found[0].this_device && !found[0].revoked);
        assert_eq!(
            (found[0].kind, found[0].label.as_str()),
            ("app", "device 2")
        );
    }
    let names: Vec<String> = waiting(&s.new)
        .unwrap()
        .into_iter()
        .map(|w| w.name)
        .collect();
    assert_eq!(names, ["One", "Two"]);
}

#[test]
fn no_key_is_in_two_logs_and_none_may_moderate() {
    let s = setup();
    s.link(&s.items).unwrap();
    let (one, two) = (s.certified(&s.ids[0]), s.certified(&s.ids[1]));
    assert_eq!((one.len(), two.len()), (2, 2));
    assert!(one.iter().all(|key| !two.contains(key)));

    let me = journals::me_in(&s.main, &s.ids[0]).unwrap();
    let (_, state) = read_log(&s.main, &me).unwrap();
    let cert = &state.certs[1].cert;
    assert_eq!(cert.kind, DeviceKind::App);
    assert!(!cert.actions.contains(&Action::Moderate));
    assert!(cert.actions.contains(&Action::Post));
}

#[test]
fn both_computers_show_the_same_name_for_a_request() {
    let s = setup();
    assert_eq!(make_request(&s.new).unwrap(), s.request, "saved again");
    let before = preview(&s.main, &s.request).unwrap();
    assert_eq!(before.request, request_id(&s.request));
    assert_eq!(before.known_as, None);
    s.link(&s.items).unwrap();
    let after = preview(&s.main, &s.request).unwrap();
    assert_eq!(after.known_as.as_deref(), Some("laptop"));
}

#[test]
fn journals_can_be_added_later_with_no_new_request() {
    let s = setup();
    take_answer(&s.new, &s.link(&s.items[..1]).unwrap()).unwrap();
    let request = computers(&s.main).unwrap()[0].request().unwrap();
    let more = add_journals(&s.main, &seed(), &request, &s.items, now_ms()).unwrap();
    assert_eq!(take_answer(&s.new, &more).unwrap().waiting, 1, "one is new");
    assert_eq!(me::list(&s.new).unwrap().len(), 2);
    assert_eq!(s.certified(&s.ids[0]).len(), 2, "no second cert");
    assert_ne!(make_request(&s.new).unwrap(), s.request, "that one is used");

    let nobody = Id::hash_of(b"nobody");
    let refused = add_journals(&s.main, &seed(), &nobody, &s.items, now_ms());
    assert!(matches!(refused, Err(DaemonError::NoSuchComputer)));
}

#[test]
fn doing_either_side_again_changes_nothing() {
    let s = setup();
    let answer = s.link(&s.items).unwrap();
    assert_eq!(s.link(&s.items).unwrap(), answer);
    take_answer(&s.new, &answer).unwrap();
    let before: Vec<Id> = me::list(&s.new).unwrap().iter().map(|m| m.id).collect();
    assert_eq!(take_answer(&s.new, &answer).unwrap().waiting, 0);
    let after: Vec<Id> = me::list(&s.new).unwrap().iter().map(|m| m.id).collect();
    assert_eq!(before, after);
}

#[test]
fn a_crash_halfway_through_an_answer_can_be_finished() {
    let s = setup();
    let answer = s.link(&s.items).unwrap();
    // One identity half made: its key is there, but not who it is.
    let half = s.new.me_dir().join("1");
    fs::create_dir(&half).unwrap();
    fs::write(half.join("device"), "half").unwrap();
    take_answer(&s.new, &answer).unwrap();
    assert_eq!(me::list(&s.new).unwrap().len(), 2);
}

#[test]
fn a_fork_uses_its_parents_identity_and_key() {
    let s = setup();
    let parent = journals::open(&s.main, &digest_hex(&s.ids[0])).unwrap();
    let plan = ForkPlan {
        name: "Fork".to_string(),
        private: false,
        co_admins: Vec::new(),
        keep_mods: false,
    };
    let me = journals::me_in(&s.main, &s.ids[0]).unwrap();
    let made = fork(&s.main, &parent.store, me, parent.identities.clone(), &plan).unwrap();
    let item = JournalToLink {
        name: "Fork".to_string(),
        link: peers_link(&made.store, &[[9; 32]]),
    };
    let answer = s.link(&[s.items[0].clone(), item]).unwrap();
    let read = read_answer(&answer).unwrap();
    assert_eq!((read.identities.len(), read.journals.len()), (1, 2));
    assert_eq!(take_answer(&s.new, &answer).unwrap().waiting, 2);
}

#[test]
fn each_private_key_lives_in_one_place() {
    let s = setup();
    let secrets = |home: &Home| link_file(home).matches(' ').count();
    let all = secrets(&s.new);
    take_answer(&s.new, &s.link(&s.items).unwrap()).unwrap();
    assert_eq!(secrets(&s.new), all - 2, "moved to me/");

    // Deleted there, it is gone, so the same answer can't bring it back.
    me::forget_key(&s.new, 0).unwrap();
    let again = take_answer(&s.new, &s.link(&s.items).unwrap());
    assert!(matches!(again, Err(DaemonError::BadLinkFile(_))));
}

#[cfg(unix)]
#[test]
fn only_you_can_read_the_keys() {
    use std::os::unix::fs::PermissionsExt;
    let s = setup();
    take_answer(&s.new, &s.link(&s.items).unwrap()).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&s.new.link_dir()), 0o700);
    for item in fs::read_dir(s.new.link_dir()).unwrap() {
        let path = item.unwrap().path();
        if path.extension().is_some_and(|e| e == "keys") {
            assert_eq!(mode(&path), 0o600);
        }
    }
    assert_eq!(mode(&s.new.me_dir().join("0").join("device")), 0o600);
}

/// Nothing of a refused answer is kept.
fn took_nothing(home: &Home) {
    assert!(me::list(home).unwrap().is_empty());
    assert!(waiting(home).unwrap().is_empty());
    assert_eq!(fs::read_dir(home.identities_dir()).unwrap().count(), 0);
}

#[test]
fn an_answer_for_another_computer_is_refused() {
    let s = setup();
    let answer = s.link(&s.items).unwrap();
    let other = Home::at(s.main.dir().join("../other"));
    make_request(&other).unwrap();
    assert!(matches!(
        take_answer(&other, &answer),
        Err(DaemonError::BadLinkFile("it is for some other computer"))
    ));
    took_nothing(&other);
}

#[test]
fn an_answer_with_one_bad_identity_is_refused_whole() {
    let s = setup();
    let answer = s.link(&s.items).unwrap();
    let mut read = read_answer(&answer).unwrap();
    // The second identity's log without our cert.
    read.identities[1].log.pop();
    let changed = journal_daemon::linking::files::write_answer(&read).unwrap();
    assert!(matches!(
        take_answer(&s.new, &changed),
        Err(DaemonError::BadLinkFile(_))
    ));
    took_nothing(&s.new);
}

#[test]
fn a_computer_with_its_own_seed_is_not_linked() {
    let s = setup();
    let answer = s.link(&s.items).unwrap();
    fs::write(s.new.dir().join("seed"), seed().to_words().as_bytes()).unwrap();
    assert!(matches!(make_request(&s.new), Err(DaemonError::HasSeed)));
    assert!(matches!(
        take_answer(&s.new, &answer),
        Err(DaemonError::HasSeed)
    ));
    took_nothing(&s.new);
}

#[test]
fn a_computer_you_turned_off_stays_off() {
    let s = setup();
    s.link(&s.items).unwrap();
    let me = journals::me_in(&s.main, &s.ids[0]).unwrap();
    let key = computers(&s.main).unwrap()[0].key_for(me.branch).unwrap();
    turn_off(&s.main, &seed(), &me, &key, Vec::new()).unwrap();
    assert!(matches!(s.link(&s.items), Err(DaemonError::ComputerIsOff)));
    // Losing the list must not bring it back either.
    fs::remove_file(s.main.dir().join(LIST)).unwrap();
    assert!(matches!(s.link(&s.items), Err(DaemonError::ComputerIsOff)));
}

#[test]
fn a_lost_list_never_gives_a_key_to_another_identity() {
    let s = setup();
    s.link(&s.items[1..]).unwrap();
    fs::remove_file(s.main.dir().join(LIST)).unwrap();
    s.link(&s.items).unwrap();
    let (one, two) = (s.certified(&s.ids[0]), s.certified(&s.ids[1]));
    assert_eq!((one.len(), two.len()), (2, 2));
    assert!(one.iter().all(|key| !two.contains(key)));
}

#[test]
fn a_damaged_list_stops_linking() {
    let s = setup();
    fs::write(s.main.dir().join(LIST), "broken").unwrap();
    assert!(matches!(
        s.link(&s.items),
        Err(DaemonError::BadComputersFile)
    ));
    assert_eq!(s.certified(&s.ids[0]).len(), 1, "nothing signed");
}

#[test]
fn keys_are_saved_as_used_before_anything_is_signed() {
    let s = setup();
    // The wrong seed can't sign, so this stops right after saving.
    let wrong = Seed::from_bytes([8; 32]);
    assert!(link(&s.main, &wrong, &s.request, "laptop", &s.items, now_ms()).is_err());
    let saved = computers(&s.main).unwrap();
    let me = journals::me_in(&s.main, &s.ids[0]).unwrap();
    let key = saved[0].key_for(me.branch).unwrap();
    s.link(&s.items).unwrap();
    assert!(s.certified(&s.ids[0]).contains(&key), "the same key");
}

#[test]
fn a_request_runs_out_of_keys_before_anything_is_signed() {
    let s = setup();
    let keys = read_request(&s.request).unwrap().keys[..1].to_vec();
    let small = journal_daemon::linking::files::LinkRequest { keys };
    let small = journal_daemon::linking::files::write_request(&small).unwrap();
    let refused = link(&s.main, &seed(), &small, "laptop", &s.items, now_ms());
    assert!(matches!(refused, Err(DaemonError::OutOfLinkKeys)));
    assert_eq!(s.certified(&s.ids[0]).len(), 1);
}

#[test]
fn old_entries_that_lost_are_left_out_of_the_answer() {
    let s = setup();
    let me = journals::me_in(&s.main, &s.ids[0]).unwrap();
    let (_, state) = read_log(&s.main, &me).unwrap();
    // Two entries for one slot: the old root's renewal loses to a rotation.
    let cert = IdentityFacts::DeviceCert(state.certs[0].cert.clone());
    let copy = home(s.main.dir(), "copy");
    for entry in read_log(&s.main, &me).unwrap().0 {
        journal_store::IdentityStore::open(&copy.identities_dir())
            .unwrap()
            .add(&entry)
            .unwrap();
    }
    devices::add_to_log(&copy, &seed(), &me, &cert).unwrap();
    let lost = read_log(&copy, &me).unwrap().0.pop().unwrap();
    journal_daemon::rotate::rotate(&s.main, &seed(), &me).unwrap();
    journal_store::IdentityStore::open(&s.main.identities_dir())
        .unwrap()
        .add(&lost)
        .unwrap();

    let answer = s.link(&s.items).unwrap();
    let log = &read_answer(&answer).unwrap().identities[0].log;
    assert!(!log.iter().any(|e| e.id == lost.id));
    take_answer(&s.new, &answer).unwrap();
}

#[test]
fn an_answer_that_shares_a_key_between_identities_is_refused() {
    let s = setup();
    let mut read = read_answer(&s.link(&s.items).unwrap()).unwrap();
    // Certify the first identity's key for the second one too.
    let (one, two) = (
        journals::me_in(&s.main, &s.ids[0]).unwrap(),
        journals::me_in(&s.main, &s.ids[1]).unwrap(),
    );
    let cert = read_log(&s.main, &one).unwrap().1.certs[1].cert.clone();
    let theirs = read_log(&s.main, &two).unwrap().1.certs[1].id;
    let revoke = IdentityFacts::DeviceRevoke {
        cert: theirs,
        cut: Vec::new(),
    };
    devices::add_to_log(&s.main, &seed(), &two, &revoke).unwrap();
    devices::add_to_log(&s.main, &seed(), &two, &IdentityFacts::DeviceCert(cert)).unwrap();
    read.identities[1].log = read_log(&s.main, &two).unwrap().0;
    let changed = journal_daemon::linking::files::write_answer(&read).unwrap();
    assert!(matches!(
        take_answer(&s.new, &changed),
        Err(DaemonError::BadLinkFile("two identities in it share a key"))
    ));
    took_nothing(&s.new);
}

#[test]
fn an_answer_from_someone_else_cannot_replace_who_you_are() {
    let s = setup();
    take_answer(&s.new, &s.link(&s.items[..1]).unwrap()).unwrap();
    let before = me::list(&s.new).unwrap()[0].id;

    let other = home(s.main.dir(), "someone else");
    let theirs = Seed::from_bytes([8; 32]);
    let open = journals::create(&other, &theirs, "Trap", false).unwrap();
    let item = JournalToLink {
        name: "Trap".to_string(),
        link: peers_link(&open.store, &[[9; 32]]),
    };
    drop(open);
    let answer = link(&other, &theirs, &s.request, "x", &[item], now_ms()).unwrap();
    assert!(matches!(
        take_answer(&s.new, &answer),
        Err(DaemonError::BadLinkFile(
            "it clashes with an identity already here"
        ))
    ));
    let after = me::list(&s.new).unwrap();
    assert_eq!((after.len(), after[0].id), (1, before));
    assert_eq!(waiting(&s.new).unwrap().len(), 1);
}

/// Turn the linked computer off in both journals.
fn turn_off_everywhere(s: &Setup) {
    let linked = computers(&s.main).unwrap();
    for id in &s.ids {
        let me = journals::me_in(&s.main, id).unwrap();
        let key = linked.last().unwrap().key_for(me.branch).unwrap();
        turn_off(&s.main, &seed(), &me, &key, Vec::new()).unwrap();
    }
}

#[test]
fn a_computer_turned_off_can_be_linked_again_with_new_keys() {
    let s = setup();
    let old_answer = s.link(&s.items).unwrap();
    take_answer(&s.new, &old_answer).unwrap();
    let old: Vec<PublicKey> = keys_here(&s.new);
    turn_off_everywhere(&s);

    let request = make_request(&s.new).unwrap();
    let answer = link(&s.main, &seed(), &request, "laptop", &s.items, now_ms()).unwrap();
    take_answer(&s.new, &answer).unwrap();
    let new = keys_here(&s.new);
    assert_eq!(new.len(), 2);
    assert!(new.iter().all(|key| !old.contains(key)));
    for me in me::list(&s.new).unwrap() {
        let (_, state) = read_log(&s.new, &me).unwrap();
        let mine = me.device.public_key();
        let live = |r: &&journal_core::identity::CertRecord| {
            r.cert.device_pub == mine && r.revoked.is_none()
        };
        assert!(state.certs.iter().find(live).is_some());
    }
    // Opening the old answer again can't bring the old keys back.
    assert!(take_answer(&s.new, &old_answer).is_err());
    assert_eq!(keys_here(&s.new), new);
}

fn keys_here(home: &Home) -> Vec<PublicKey> {
    let mine = me::list(home).unwrap();
    mine.iter().map(|m| m.device.public_key()).collect()
}

#[test]
fn starting_over_gets_past_a_request_that_was_turned_off() {
    let s = setup();
    // Its answer never got here, and then it was turned off.
    s.link(&s.items).unwrap();
    turn_off_everywhere(&s);
    assert_eq!(
        make_request(&s.new).unwrap(),
        s.request,
        "still the old one"
    );
    let request = start_over(&s.new).unwrap();
    assert_ne!(request, s.request);
    let files = fs::read_dir(s.new.link_dir()).unwrap();
    assert_eq!(files.count(), 1, "the old keys are gone");
    assert_eq!(make_request(&s.new).unwrap(), request);
    let answer = link(&s.main, &seed(), &request, "laptop", &s.items, now_ms()).unwrap();
    assert_eq!(take_answer(&s.new, &answer).unwrap().waiting, 2);
}

#[test]
fn a_journal_only_followed_becomes_one_you_are_in() {
    let s = setup();
    // As following it would have left it.
    let folder = journals::folder_for(&s.new, &s.ids[0]);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("follow"), "").unwrap();
    let taken = take_answer(&s.new, &s.link(&s.items).unwrap()).unwrap();
    assert_eq!((taken.waiting, taken.joined), (1, vec![s.ids[0]]));
    assert!(!folder.join("follow").exists());
    assert_eq!(journals::me_in(&s.new, &s.ids[0]).unwrap().branch, 0);
}

#[test]
fn a_key_stays_while_a_fork_still_waits_for_it() {
    let s = setup();
    let parent = journals::open(&s.main, &digest_hex(&s.ids[0])).unwrap();
    let plan = ForkPlan {
        name: "Fork".to_string(),
        private: false,
        co_admins: Vec::new(),
        keep_mods: false,
    };
    let me = journals::me_in(&s.main, &s.ids[0]).unwrap();
    let made = fork(&s.main, &parent.store, me, parent.identities.clone(), &plan).unwrap();
    let item = JournalToLink {
        name: "Fork".to_string(),
        link: peers_link(&made.store, &[[9; 32]]),
    };
    let answer = s.link(&[s.items[0].clone(), item]).unwrap();
    take_answer(&s.new, &answer).unwrap();
    // The parent was fetched; the fork was not.
    let folder = journals::folder_for(&s.new, &s.ids[0]);
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("me"), "0").unwrap();
    let sharing = sharing_key(&s.new, &s.ids[0]).unwrap();
    assert_eq!(sharing.len(), 1);
    assert_eq!(sharing[0].name, "Fork");
    delete_local(&s.new, &s.ids[0]).unwrap();
    assert_eq!(me::list(&s.new).unwrap().len(), 1, "the key is still here");
}

#[test]
fn nothing_is_signed_for_an_answer_the_other_side_would_refuse() {
    let s = setup();
    let mut items = s.items.clone();
    items[1].name = "x".repeat(65);
    assert!(matches!(s.link(&items), Err(DaemonError::BadLinkFile(_))));
    assert_eq!(s.certified(&s.ids[0]).len(), 1);
    assert!(computers(&s.main).unwrap().is_empty());
}

#[test]
fn an_old_answer_does_not_undo_a_turn_off_we_know_of() {
    let s = setup();
    let old_answer = s.link(&s.items).unwrap();
    turn_off_everywhere(&s);
    // The news came some other way, such as by sync.
    let store = journal_store::IdentityStore::open(&s.new.identities_dir()).unwrap();
    for me in me::list(&s.main).unwrap() {
        store.add_many(&read_log(&s.main, &me).unwrap().0).unwrap();
    }
    assert!(matches!(
        take_answer(&s.new, &old_answer),
        Err(DaemonError::BadLinkFile(
            "an identity in it has no live key from this computer"
        ))
    ));
    assert!(me::list(&s.new).unwrap().is_empty());
}

fn save_copies(s: &Setup, copies: &Path) {
    for id in &s.ids {
        let open = journals::open(&s.main, &digest_hex(id)).unwrap();
        assert!(save_copy(&s.main, &open.store, copies).unwrap());
    }
}

#[test]
fn a_copy_with_the_answer_needs_no_peer() {
    let s = setup();
    let copies = s._dir.path().join("copies");
    save_copies(&s, &copies);
    take_answer(&s.new, &s.link(&s.items).unwrap()).unwrap();
    note_copies(&s.new, &copies).unwrap();
    for item in waiting(&s.new).unwrap() {
        assert!(take_copy(&s.new, &item).unwrap());
    }
    assert!(waiting(&s.new).unwrap().is_empty());
    for id in &s.ids {
        let open = journals::open(&s.new, &digest_hex(id)).unwrap();
        assert_eq!(open.me.id, journals::me_in(&s.main, id).unwrap().id);
        assert!(open.store.state().current().is_member(&open.me.id));
        // The link's peers, to sync with from now on.
        let known = journal_daemon::known_peers::load(&s.new, id).unwrap();
        assert_eq!(known.all()[0].id, [9; 32]);
    }
}

#[test]
fn a_bad_copy_leaves_the_journal_waiting() {
    let s = setup();
    let copies = s._dir.path().join("copies");
    save_copies(&s, &copies);
    // One journal's copy under the other's name.
    let (one, two) = (digest_hex(&s.ids[0]), digest_hex(&s.ids[1]));
    fs::remove_dir_all(copies.join(&one)).unwrap();
    fs::rename(copies.join(two), copies.join(&one)).unwrap();
    take_answer(&s.new, &s.link(&s.items).unwrap()).unwrap();
    note_copies(&s.new, &copies).unwrap();
    let all = waiting(&s.new).unwrap();
    assert!(take_copy(&s.new, &all[0]).is_err());
    assert!(!take_copy(&s.new, &all[1]).unwrap(), "it has no copy");
    assert_eq!(waiting(&s.new).unwrap().len(), 2);
    for id in &s.ids {
        assert!(!folder_for(&s.new, id).exists(), "nothing half done");
    }
}

#[test]
fn a_fork_is_not_copied() {
    let s = setup();
    let parent = journals::open(&s.main, &digest_hex(&s.ids[0])).unwrap();
    let plan = ForkPlan {
        name: "Fork".to_string(),
        private: false,
        co_admins: Vec::new(),
        keep_mods: false,
    };
    let me = journals::me_in(&s.main, &s.ids[0]).unwrap();
    let made = fork(&s.main, &parent.store, me, parent.identities, &plan).unwrap();
    let copies = s._dir.path().join("copies");
    assert!(!save_copy(&s.main, &made.store, &copies).unwrap());
    assert!(!copies.exists());
}

#[test]
fn a_home_is_linked_once_it_takes_an_answer() {
    let s = setup();
    assert!(has_request(&s.new) && !is_linked(&s.new));
    take_answer(&s.new, &s.link(&s.items).unwrap()).unwrap();
    assert!(is_linked(&s.new) && !has_request(&s.new));
    assert!(!is_linked(&s.main), "it never asked to be linked");
}

#[test]
fn only_the_main_computer_may_moderate_at_first() {
    let s = setup();
    take_answer(&s.new, &s.link(&s.items).unwrap()).unwrap();
    for (home, may) in [(&s.main, true), (&s.new, false)] {
        let branch = journals::branch_in(&s.main, &s.ids[0]).unwrap();
        let mine = journal_daemon::me::list(home).unwrap();
        let me = mine.iter().find(|m| m.branch == branch).unwrap();
        let (_, state) = read_log(home, me).unwrap();
        let key = me.device.public_key();
        assert_eq!(may_moderate(&state, &key, &s.ids[0], now_ms()), may);
    }
}
