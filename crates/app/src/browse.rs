//! The "Browse…" buttons: the system's own window for picking a folder or
//! a link file. The page gets back only the path you picked. Listed in
//! build.rs and capabilities/main.json.

use journal_daemon::linking::places::{ANSWER_ENDING, REQUEST_ENDING};
use tauri::WebviewWindow;
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder, FilePath};
use tokio::sync::oneshot;

type Reply<T> = Result<T, String>;

/// None if you closed the window without picking.
#[tauri::command]
pub async fn browse_folder(window: WebviewWindow) -> Reply<Option<String>> {
    let (send, picked) = oneshot::channel();
    dialog(&window).pick_folder(move |path| drop(send.send(path)));
    answer(picked).await
}

/// Pick a link request, or an answer. Shows only files with that ending.
#[tauri::command]
pub async fn browse_link_file(window: WebviewWindow, kind: String) -> Reply<Option<String>> {
    let (name, ending) = file_kind(&kind)?;
    let (send, picked) = oneshot::channel();
    dialog(&window)
        .add_filter(name, &[ending])
        .pick_file(move |path| drop(send.send(path)));
    answer(picked).await
}

fn dialog(window: &WebviewWindow) -> FileDialogBuilder<tauri::Wry> {
    window.dialog().file().set_parent(window)
}

fn file_kind(kind: &str) -> Reply<(&'static str, &'static str)> {
    match kind {
        "request" => Ok(("Link request", REQUEST_ENDING)),
        "answer" => Ok(("Link answer", ANSWER_ENDING)),
        _ => Err("that isn't a kind of link file".to_string()),
    }
}

async fn answer(picked: oneshot::Receiver<Option<FilePath>>) -> Reply<Option<String>> {
    let path = picked
        .await
        .map_err(|_| "the file window didn't open; type the path instead".to_string())?;
    path.map(shown).transpose()
}

/// The path as text. One that isn't plain text can't go through the page
/// and back without changing.
fn shown(path: FilePath) -> Reply<String> {
    let path = path.into_path().map_err(|e| e.to_string())?;
    path.into_os_string()
        .into_string()
        .map_err(|_| "that name has letters this app can't read; rename it first".to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[tokio::test]
    async fn a_pick_comes_back_as_text_and_a_cancel_as_nothing() {
        let (send, picked) = oneshot::channel();
        send.send(Some(PathBuf::from("/media/my usb").into()))
            .unwrap();
        assert_eq!(answer(picked).await.unwrap().unwrap(), "/media/my usb");

        let (send, picked) = oneshot::channel();
        send.send(None).unwrap();
        assert!(answer(picked).await.unwrap().is_none());

        let (send, picked) = oneshot::channel::<Option<FilePath>>();
        drop(send);
        assert!(answer(picked).await.is_err(), "the window never opened");
    }

    #[test]
    fn only_link_files_can_be_browsed_for() {
        assert_eq!(file_kind("answer").unwrap().1, ANSWER_ENDING);
        assert_eq!(file_kind("request").unwrap().1, REQUEST_ENDING);
        assert!(file_kind("seed").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_text_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let odd = std::ffi::OsString::from_vec(vec![b'/', 0xff]);
        assert!(shown(PathBuf::from(odd).into()).is_err());
    }
}
