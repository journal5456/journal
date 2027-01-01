// Test helpers may panic; that is how a test fails.
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The link request and answer files (SPEC §4.4).

#[path = "../../core/tests/common/mod.rs"]
mod common;

use common::{from_hex, lookup, named_values, to_hex};
use journal_core::identity::{
    Action, DeviceCert, DeviceKind, IdentityFacts, JournalScope, build_identity,
};
use journal_core::{Id, PublicKey, SecretKey, Seed, SignedEnvelope, next_root_hash, root_key};
use journal_daemon::DaemonError;
use journal_daemon::linking::files::{
    AnswerIdentity, AnswerJournal, LinkAnswer, LinkRequest, MAX_ANSWER_BYTES, MAX_REQUEST_BYTES,
    REQUEST_KEYS, load_file, read_answer, read_request, request_id, save_file, write_answer,
    write_request,
};
use journal_daemon::sign::{Draft, sign_draft};

const VECTORS: &str = include_str!("../../../tests/vectors/link_files.txt");

fn key(n: u8) -> PublicKey {
    SecretKey::from_bytes(&[n; 32]).public_key()
}

fn request() -> LinkRequest {
    LinkRequest {
        keys: vec![key(1), key(2), key(3)],
    }
}

fn entry(facts: &IdentityFacts, after: Option<&SignedEnvelope>, branch: u32) -> SignedEnvelope {
    let draft = Draft {
        log: after.map(|e| e.envelope.log.unwrap_or(e.id)),
        author: after.map(|e| e.envelope.log.unwrap_or(e.id)),
        entry_type: facts.entry_type().to_string(),
        facts: facts.to_value(),
        seq: after.map_or(0, |e| e.envelope.seq + 1),
        prev: after.map(|e| e.id),
        parents: after.map(|e| e.id).into_iter().collect(),
        words: None,
        not_before: 0,
        time: Some(1_000_000),
    };
    let root = root_key(&Seed::from_bytes([7; 32]), branch, 0);
    sign_draft(draft, &root).unwrap().entry
}

/// An inception and a cert for `device`, with fixed times.
fn identity(branch: u32, device: PublicKey) -> AnswerIdentity {
    let seed = Seed::from_bytes([7; 32]);
    let first = entry(
        &IdentityFacts::Inception {
            root_pub: root_key(&seed, branch, 0).public_key(),
            next_root_hash: next_root_hash(&root_key(&seed, branch, 1).public_key()),
        },
        None,
        branch,
    );
    let cert = IdentityFacts::DeviceCert(DeviceCert {
        device_pub: device,
        kind: DeviceKind::App,
        label: "device 2".to_string(),
        journals: JournalScope::All,
        actions: vec![Action::Post],
        expires: 2_000_000,
    });
    let second = entry(&cert, Some(&first), branch);
    let log = vec![first, second];
    AnswerIdentity {
        branch,
        main_key: key(100),
        state: build_identity(&log[0].id, &log).unwrap(),
        log,
    }
}

fn journal(n: u8, branch: u32) -> AnswerJournal {
    let id = Id::hash_of(&[n]);
    AnswerJournal {
        branch,
        link: format!("jrnl:{}?peer={}", to_hex(&id.to_bytes()), to_hex(&[n; 32])),
        name: format!("Club {n}"),
    }
}

fn answer() -> LinkAnswer {
    LinkAnswer {
        request: request_id(&write_request(&request()).unwrap()),
        identities: vec![identity(0, key(1)), identity(4, key(2))],
        journals: vec![journal(1, 0), journal(2, 4), journal(3, 4)],
    }
}

#[test]
fn files_match_the_vectors() {
    let values = named_values(VECTORS);
    let asked = from_hex(lookup(&values, "request"));
    assert_eq!(write_request(&request()).unwrap(), asked);
    assert_eq!(read_request(&asked).unwrap(), request());
    assert_eq!(
        to_hex(&request_id(&asked).to_bytes()),
        lookup(&values, "request.id")
    );
    let answered = from_hex(lookup(&values, "answer"));
    assert_eq!(write_answer(&answer()).unwrap(), answered);
    assert_eq!(read_answer(&answered).unwrap(), answer());
}

/// Run by hand to make the vector file again, only on purpose.
#[test]
#[ignore]
fn print_link_file_vectors() {
    let asked = write_request(&request()).unwrap();
    println!("request = {}", to_hex(&asked));
    println!("request.id = {}", to_hex(&request_id(&asked).to_bytes()));
    println!("answer = {}", to_hex(&write_answer(&answer()).unwrap()));
}

#[test]
fn a_full_request_fits() {
    let keys = (0..REQUEST_KEYS).map(|n| key(n as u8 + 1)).collect();
    let bytes = write_request(&LinkRequest { keys }).unwrap();
    assert!(bytes.len() <= MAX_REQUEST_BYTES);
    assert_eq!(read_request(&bytes).unwrap().keys.len(), REQUEST_KEYS);
}

fn refused<T: std::fmt::Debug>(result: Result<T, DaemonError>, why: &str) {
    match result {
        Err(DaemonError::BadLinkFile(said)) => assert_eq!(said, why),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bad_requests_are_refused() {
    let none = write_request(&LinkRequest { keys: vec![] }).unwrap();
    refused(read_request(&none), "it has no keys");
    let keys = vec![key(1), key(1)];
    refused(
        read_request(&write_request(&LinkRequest { keys }).unwrap()),
        "a key is in it twice",
    );
    let keys = (0..=REQUEST_KEYS).map(|n| key(n as u8 + 1)).collect();
    refused(
        read_request(&write_request(&LinkRequest { keys }).unwrap()),
        "it holds too much",
    );
    refused(
        read_request(&vec![0; MAX_REQUEST_BYTES + 1]),
        "it is too big",
    );
    refused(
        read_request(
            &write_answer(&LinkAnswer {
                identities: vec![],
                journals: vec![],
                ..answer()
            })
            .unwrap(),
        ),
        "it is some other kind of file",
    );
    let good = write_request(&request()).unwrap();
    for cut in 0..good.len() {
        assert!(read_request(&good[..cut]).is_err(), "cut at {cut}");
    }
    let mut more = good;
    more.push(0);
    refused(read_request(&more), "it is damaged");
}

fn read_back(change: impl FnOnce(&mut LinkAnswer)) -> Result<LinkAnswer, DaemonError> {
    let mut answer = answer();
    change(&mut answer);
    read_answer(&write_answer(&answer).unwrap())
}

#[test]
fn bad_answers_are_refused() {
    assert!(read_back(|_| {}).is_ok());
    refused(
        read_back(|a| a.journals[0].branch = 9),
        "a journal in it has no identity",
    );
    refused(
        read_back(|a| a.journals[1] = a.journals[0].clone()),
        "a journal is in it twice",
    );
    refused(
        read_back(|a| a.identities[1].branch = 0),
        "an identity is in it twice",
    );
    refused(
        read_back(|a| {
            a.journals[0]
                .link
                .push_str(&format!("&invite={}", "01".repeat(32)))
        }),
        "a journal's link in it has an invite",
    );
    refused(
        read_back(|a| a.journals[0].link = "https://example.com".to_string()),
        "a journal's link in it is bad",
    );
    refused(
        read_back(|a| a.journals[0].name = "two\nlines".to_string()),
        "a journal's name in it is bad",
    );
    refused(
        read_back(|a| a.identities[0].log.clear()),
        "an identity in it is empty",
    );
    refused(read_answer(&vec![0; MAX_ANSWER_BYTES + 1]), "it is too big");
}

#[test]
fn a_log_that_is_not_whole_is_refused() {
    // Someone else's entry slipped in.
    refused(
        read_back(|a| {
            let other = a.identities[1].log[1].clone();
            a.identities[0].log.push(other);
        }),
        "an identity in it is not whole",
    );
    // The start is missing.
    refused(
        read_back(|a| {
            a.identities[0].log.remove(0);
        }),
        "it is damaged",
    );
    // A changed signature.
    let good = write_answer(&answer()).unwrap();
    let signature = answer().identities[0].log[1].signature.as_bytes().to_vec();
    let at = good
        .windows(signature.len())
        .position(|w| w == signature)
        .unwrap();
    let mut changed = good;
    changed[at] ^= 1;
    refused(read_answer(&changed), "it is damaged");
}

#[test]
fn files_are_saved_once_and_read_with_a_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("request");
    save_file(&path, b"12345").unwrap();
    assert_eq!(load_file(&path, 5).unwrap(), b"12345");
    refused(load_file(&path, 4), "it is too big");
    assert!(save_file(&path, b"other").is_err(), "never replaces a file");
    assert_eq!(load_file(&path, 5).unwrap(), b"12345");
}
