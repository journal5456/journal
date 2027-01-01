//! A gateway holds no keys: nothing to steal, and nothing to sign with
//! (SPEC §3).

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use journal_daemon::Home;
use journal_daemon::seed_store::{SeedState, seed_state};

/// An error if this data folder holds a seed or device keys, in use or
/// waiting to be linked.
pub fn must_hold_no_keys(home: &Home) -> Result<(), String> {
    if seed_state(home) != SeedState::None
        || holds_any(&home.me_dir())?
        || holds_any(&home.link_dir())?
    {
        return Err(format!(
            "{} holds a seed or keys; please use a data folder of its own",
            home.dir().display()
        ));
    }
    Ok(())
}

fn holds_any(dir: &Path) -> Result<bool, String> {
    match fs::read_dir(dir) {
        Ok(mut inside) => Ok(inside.next().is_some()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}
