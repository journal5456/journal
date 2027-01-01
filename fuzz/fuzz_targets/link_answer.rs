#![no_main]
#![forbid(unsafe_code)]

use journal_daemon::linking::files::{read_answer, write_answer};
use libfuzzer_sys::fuzz_target;

// What reads back is written exactly the same way.
fuzz_target!(|data: &[u8]| {
    if let Ok(answer) = read_answer(data) {
        for journal in &answer.journals {
            assert!(answer.identities.iter().any(|i| i.branch == journal.branch));
        }
        assert_eq!(write_answer(&answer).ok().as_deref(), Some(data));
    }
});
