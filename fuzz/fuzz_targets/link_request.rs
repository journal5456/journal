#![no_main]
#![forbid(unsafe_code)]

use journal_daemon::linking::files::{REQUEST_KEYS, read_request, write_request};
use libfuzzer_sys::fuzz_target;

// What reads back is written exactly the same way.
fuzz_target!(|data: &[u8]| {
    if let Ok(request) = read_request(data) {
        assert!((1..=REQUEST_KEYS).contains(&request.keys.len()));
        assert_eq!(write_request(&request).ok().as_deref(), Some(data));
    }
});
