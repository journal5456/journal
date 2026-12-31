//! Invites, exports, joining, and importing.

use std::io::Write;

use crate::args::Command;
use crate::error::CliError;
use crate::node_key::node_key;
use crate::{export, sharing};
use journal_daemon::Home;
use journal_daemon::hex::digest_hex;
use journal_daemon::journals::{self, OpenJournal};
use journal_daemon::links::peers_to_name;
use journal_daemon::{blocked_nodes, known_peers};
use journal_sync::peers::KnownPeers;

pub fn run_sharing(home: &Home, command: Command, out: &mut impl Write) -> Result<(), CliError> {
    match command {
        Command::Invite {
            journal,
            uses,
            only_me,
        } => {
            let mut open = journals::open(home, &journal)?;
            let peers = peers_for_link(home, &open, only_me)?;
            let link = sharing::invite(&mut open, uses, &peers)?;
            if peers.len() == 1 {
                writeln!(
                    out,
                    "This link names only this computer: people can join while it runs serve."
                )?;
            } else {
                writeln!(
                    out,
                    "Before you go offline, run: journal {journal} sync\n\
                     Your peers can't let people in until they have this invite."
                )?;
            }
            writeln!(
                out,
                "Give this link to the person joining (it works {uses} time(s)):"
            )?;
            writeln!(out, "{link}")?;
        }
        Command::ShareLink { journal, only_me } => {
            let open = journals::open(home, &journal)?;
            let peers = peers_for_link(home, &open, only_me)?;
            writeln!(out, "Members can join with this link (no invite needed):")?;
            writeln!(out, "{}", sharing::share_link(&open, &peers))?;
        }
        Command::Export { journal, dir } => {
            let open = journals::open(home, &journal)?;
            let count = export::export(home, &open, &dir)?;
            writeln!(out, "Exported {count} entries to {}", dir.display())?;
        }
        Command::Join { link, dir } => {
            let seed = crate::seed_file::read_seed(home)?;
            let open = sharing::join(home, &seed, &link, &dir)?;
            writeln!(out, "Joined {}", digest_hex(&open.store.id()))?;
            writeln!(out, "You are identity {} in it.", open.me.branch)?;
            writeln!(
                out,
                "Export it back to the person who invited you, so they see you joined."
            )?;
        }
        Command::Import { dir } => {
            let (journal, took) = sharing::import(home, &dir)?;
            writeln!(
                out,
                "Took in {} new entries for {} ({} waiting, {} refused)",
                took.new,
                digest_hex(&journal),
                took.waiting,
                took.refused
            )?;
        }
        _ => {}
    }
    Ok(())
}

/// The peers a new link names: us, and a few others unless `only_me`.
fn peers_for_link(
    home: &Home,
    open: &OpenJournal,
    only_me: bool,
) -> Result<Vec<[u8; 32]>, CliError> {
    let node = journal_daemon::node_id(&node_key(home)?);
    let known = if only_me {
        KnownPeers::new()
    } else {
        known_peers::load(home, &open.store.id())?
    };
    let blocked = blocked_nodes::load(home);
    Ok(peers_to_name(node, &known, |p| blocked.contains(p)))
}
