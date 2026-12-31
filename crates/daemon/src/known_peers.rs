//! Each journal's known peers on disk: a `peers` file in its folder, one
//! per line as `NODE_ID[@IP:PORT] MISSES`, then `heard` if we have synced
//! with it. Older files lack that word, and older versions skip it.

use std::fs;

use journal_core::Id;
use journal_sync::peers::{KnownPeer, KnownPeers};

use crate::error::DaemonError;
use crate::home::Home;
use crate::journals::folder_for;
use crate::node::PeerAddr;
use crate::peer::{parse_peer, peer_text};

const HEARD: &str = "heard";

pub fn load(home: &Home, journal: &Id) -> Result<KnownPeers, DaemonError> {
    let path = folder_for(home, journal).join("peers");
    let mut known = KnownPeers::new();
    if !path.exists() {
        return Ok(known);
    }
    // A damaged line is skipped: these are hints, not data we must keep.
    for line in fs::read_to_string(&path)?.lines() {
        let mut parts = line.split_whitespace();
        let Some(Ok(peer)) = parts.next().map(parse_peer) else {
            continue;
        };
        let misses = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        let heard = parts.next() == Some(HEARD);
        known.restore(KnownPeer {
            id: peer.id,
            addr: peer.addr,
            misses,
            heard,
        });
    }
    Ok(known)
}

pub fn save(home: &Home, journal: &Id, known: &KnownPeers) -> Result<(), DaemonError> {
    let mut text = String::new();
    for peer in known.all() {
        let addr = PeerAddr {
            id: peer.id,
            addr: peer.addr,
        };
        text.push_str(&format!("{} {}", peer_text(&addr), peer.misses));
        if peer.heard {
            text.push_str(&format!(" {HEARD}"));
        }
        text.push('\n');
    }
    fs::write(folder_for(home, journal).join("peers"), text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peers_file_keeps_who_we_heard_from() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().to_path_buf());
        let journal = Id::hash_of(b"journal");
        let folder = folder_for(&home, &journal);
        fs::create_dir_all(&folder).unwrap();
        // As an older version wrote it: nobody is marked.
        let (one, two) = ("01".repeat(32), "02".repeat(32));
        fs::write(folder.join("peers"), format!("{one} 0\n{two} 7\n")).unwrap();
        let mut known = load(&home, &journal).unwrap();
        assert!(known.all().iter().all(|p| !p.heard));

        known.heard_from(&[2; 32]);
        save(&home, &journal, &known).unwrap();
        let text = fs::read_to_string(folder.join("peers")).unwrap();
        assert_eq!(text, format!("{one} 0\n{two} 7 heard\n"));
        assert_eq!(load(&home, &journal).unwrap(), known);
    }
}
