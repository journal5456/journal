//! Where link files go. You type a folder, such as a USB stick, and the
//! files name themselves after the request:
//!
//! ```text
//! lusab-dorif.jrnl-request
//! lusab-dorif.jrnl-answer
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use journal_core::Id;
use journal_core::display::proquint_name;

use crate::error::DaemonError;
use crate::home::user_dir;
use crate::linking::files::{bad, load_file, save_file};

pub const REQUEST_ENDING: &str = "jrnl-request";
pub const ANSWER_ENDING: &str = "jrnl-answer";

/// Most files of one name in a folder. Far more than anyone makes.
const MOST_OF_ONE_NAME: u32 = 100;

/// A path as people type it: `~` is your own folder, and quotes around it
/// (as Windows copies them) are dropped.
pub fn typed_path(text: &str) -> Result<PathBuf, DaemonError> {
    // One you picked is right as it is, even with a space at the end.
    let exact = Path::new(text);
    if exact.is_absolute() && exact.exists() {
        return Ok(exact.to_path_buf());
    }
    let text = text.trim().trim_matches('"').trim();
    if text.is_empty() {
        return Err(bad("type where it is first"));
    }
    let in_home = match text {
        "~" => Some(""),
        _ => text.strip_prefix("~/"),
    };
    match (in_home, user_dir()) {
        (Some(rest), Some(dir)) => Ok(dir.join(rest)),
        _ => Ok(PathBuf::from(text)),
    }
}

/// The folder someone typed, which must be there.
pub fn typed_folder(text: &str) -> Result<PathBuf, DaemonError> {
    let path = typed_path(text)?;
    if !path.is_dir() {
        return Err(bad("that folder isn't there"));
    }
    Ok(path)
}

/// Save in this folder, named after the request. A file already there is
/// kept: the same one is used again, and a different one gets a new name
/// next to it.
pub fn save_in(
    folder: &Path,
    request: &Id,
    ending: &str,
    bytes: &[u8],
) -> Result<PathBuf, DaemonError> {
    let name = proquint_name(request);
    for n in 1..=MOST_OF_ONE_NAME {
        let file = match n {
            1 => format!("{name}.{ending}"),
            _ => format!("{name}-{n}.{ending}"),
        };
        let path = folder.join(file);
        if !path.exists() {
            save_file(&path, bytes)?;
            return Ok(path);
        }
        if load_file(&path, bytes.len()).is_ok_and(|old| old == bytes) {
            return Ok(path);
        }
    }
    Err(bad("that folder has too many old ones; delete some"))
}

/// Macs leave a hidden `._name` next to a file on a USB stick.
fn is_hidden(path: &Path) -> bool {
    let name = path.file_name().map(|name| name.to_string_lossy());
    name.is_some_and(|name| name.starts_with('.'))
}

/// The file someone typed, or the only one with this ending in the folder
/// they typed.
pub fn find_file(text: &str, ending: &str) -> Result<PathBuf, DaemonError> {
    let path = typed_path(text)?;
    if path.is_file() {
        return Ok(path);
    }
    if !path.is_dir() {
        return Err(bad("there is no such file or folder"));
    }
    let mut found = Vec::new();
    for item in fs::read_dir(&path)? {
        let path = item?.path();
        if !is_hidden(&path) && path.extension().is_some_and(|e| e == ending) && path.is_file() {
            found.push(path);
        }
    }
    match found.len() {
        0 => Err(bad("there is none in that folder")),
        1 => Ok(found.remove(0)),
        _ => Err(bad(
            "that folder has more than one; type the whole path of the one you want",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_paths_may_have_quotes_or_a_tilde() {
        let plain = PathBuf::from("/media/usb");
        assert_eq!(typed_path(" /media/usb ").unwrap(), plain);
        assert_eq!(typed_path("\"/media/usb\"").unwrap(), plain);
        assert!(typed_path("  ").is_err());
        let mine = user_dir().unwrap();
        assert_eq!(typed_path("~").unwrap(), mine);
        assert_eq!(typed_path("~/usb").unwrap(), mine.join("usb"));
        // Only your own folder, as in a shell's `~name`.
        assert_eq!(typed_path("~sam").unwrap(), PathBuf::from("~sam"));
    }

    #[test]
    fn a_picked_folder_is_used_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        // Windows drops a space at the end of a name, so put it inside.
        let odd = dir.path().join("My Stick ").join("in");
        fs::create_dir_all(&odd).unwrap();
        let odd = odd.parent().unwrap();
        fs::create_dir_all(dir.path().join("My Stick")).unwrap();
        assert_eq!(typed_folder(&odd.display().to_string()).unwrap(), odd);
    }

    #[test]
    fn saving_keeps_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let id = Id::hash_of(b"request");
        let save = |bytes: &[u8]| save_in(dir.path(), &id, ANSWER_ENDING, bytes).unwrap();
        let first = save(b"one");
        assert_eq!(save(b"one"), first);
        let second = save(b"two two");
        assert_ne!(second, first);
        assert_eq!(fs::read(&first).unwrap(), b"one");
        assert_eq!(fs::read(&second).unwrap(), b"two two");
    }

    #[test]
    fn a_folder_will_do_if_it_has_only_one() {
        let dir = tempfile::tempdir().unwrap();
        let typed = dir.path().display().to_string();
        assert!(find_file(&typed, ANSWER_ENDING).is_err());
        let (one, two) = (Id::hash_of(b"1"), Id::hash_of(b"2"));
        let first = save_in(dir.path(), &one, ANSWER_ENDING, b"1").unwrap();
        save_in(dir.path(), &one, REQUEST_ENDING, b"r").unwrap();
        let name = first.file_name().unwrap().to_string_lossy();
        fs::write(dir.path().join(format!("._{name}")), b"mac").unwrap();
        assert_eq!(find_file(&typed, ANSWER_ENDING).unwrap(), first);
        save_in(dir.path(), &two, ANSWER_ENDING, b"2").unwrap();
        assert!(find_file(&typed, ANSWER_ENDING).is_err());
        let whole = first.display().to_string();
        assert_eq!(find_file(&whole, ANSWER_ENDING).unwrap(), first);
    }
}
