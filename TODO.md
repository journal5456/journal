# To do later

Ideas for a later release. Not part of the PLAN.md steps. Not a promise:
things we might do, or that someone could send as a pull request.

## Known bugs

### An invite's use count doesn't hold for joins over the network

Found 2026-12-30. Not fixed yet. Next up, in its own branch: talk the
design through first, since it changes SPEC §6.6.

- **See it:** make an invite for 1 person. Bob joins with it over the
  network. Later, Carol joins with the same link. Both are members, on
  everyone's copy, and stay members. Nobody is orphaned or removed.
- **Not only at the same moment:** SPEC §6.6 accepts that two people who
  join at once may both get in. But a network join signs its admit from
  the link alone, with only the invite as its parent. So it never knows
  of earlier joins, and the count is never reached, even days later.
- **What it means:** the secret link is what keeps strangers and bots
  out, not the count. Anyone who has a link can join with any number of
  new identities, or pass it on. Nobody has to be offline for this, and
  someone without the link still can't get in.
- **What helps today:** share links in private. Probation, if it is on,
  holds a newcomer's posts until a mod approves them. Mods can remove
  members. The app and CLI have no way to revoke an invite.

What we want:

- **Close an invite when it is full (chosen 2026-12-30).** The inviter's
  app counts the joins it sees. At the limit it signs `invite.revoke` by
  itself. The people it saw stay; anyone else who used the link is out
  on every copy after a sync, with anyone they invited. The core rules
  do this today, in any order of arrival (tried in a throwaway test).
  - No copy may pick "who was first" by itself: join times can be faked,
    so a latecomer could push out the real guest.
  - After time offline, sync first, then count. If too many got in, ask
    the inviter whom to keep. Don't guess: a friend may have joined
    fairly while the app was closed.
  - The person who is out should read "This invite was already used. Ask
    for a new one." Check they can rejoin: today a join is refused if
    the journal is already on the computer.
  - Mods' and admins' apps close a full invite too. The rules let them,
    with a reason, and then it doesn't all hang on the inviter's app. A
    web gateway can't, and shouldn't hold a mod's key to do it.
- **A button to revoke an invite** in the app, and a CLI command. Same
  entry, signed by hand.
- **A) Invites that run out (wanted too).** Closing needs the inviter's
  app online; this covers the time it is not. The end time goes in the
  signed invite, and each peer checks its own clock when someone comes
  to join. The join's own time can be faked, so don't trust it. It's not
  perfect: a changed peer could still let someone in, so the inviter's
  app also closes the invite once it is back. A week by default, with a
  choice of a day, a week, or a month. To decide: how older versions
  read an invite with an end time (it may need a new protocol level,
  SPEC §13).
- **Build order:** close when full and the revoke button, then B, then A.
  Closing needs no new format; an end time does.
- **B) Show who invited whom.** Each admit already names its invite, and
  so its maker. The app doesn't show it. Put "invited by" on the member
  list, and list your invites with who joined by each one. Then a leaked
  link is easy to spot.
- **C) Write down how to remove an invite tree.** This is built (SPEC
  §6.2, branch revoke): on a member, choose Remove, then tick "Also
  remove everyone who joined through their invites". It goes all the way
  down, can hide their posts too, and also stops that member's invites.
  It skips mods and admins and everyone below them. Still missing: help
  text for people, a CLI command, and a way to remove everyone who came
  in by one leaked link, which matters when an admin made it.

## Secrets in memory

- Done: the seed, keys, passphrases, and the copies made on the way are
  wiped when dropped (`zeroize`). Still not wiped: the 24 words while the
  app's page shows them (browser memory), and any copy Rust makes when it
  moves a value. Both are best effort; a seed in memory is only as safe
  as the computer.

## Disk

- Done: deleted and pruned words leave no trace in the journal folder's
  files (index, its WAL, body store, journal file); a test scans every
  file for them. Pruned words you wrote stay in `kept/`, as proof (SPEC
  §9.5). Still possible: the file system or an SSD keeps old blocks until
  they are reused. No program can promise more; full-disk encryption is
  the answer there, and users choose that themselves.

## Try it by hand (done)

- Done: the app synced between two machines on the same network, and
  after time offline (the peer back-off fix came out of this).

## Desktop app

- Lookalike warnings (SPEC §5.4, PLAN step 8 "done when") are put off.
  Petnames do most of the work. Ideas when we come back: bigger sigils
  with more colors (7×7 and more colors is about 30 bits, up from 19, so
  a fake is much harder to make; this changes SPEC §4.7 and every sigil),
  or warnings only for nicknames once they exist (hand-made confusables
  table, no new crate).

## Features

- A second desktop as the same person, and "I lost this device": now PLAN.md step 11.
- Restoring your 24 words brings back your seed, not your old identities. If you
  then join a journal, you are a new person there. The app doesn't say so, and
  its welcome page says the words "get everything back on a new computer". Fix
  the words in the app, or at least add a note to the docs.
- Web: lost your browser data? Type your 24 words on the web to sign in again (SPEC §4.4).
- App: join more journals as an identity brought over from the web. Today an import brings one journal.
- Web: give the web pages the app's softer look (round corners, card for the open post, pill buttons).
- The app as a book: it syncs while open, and when closed nothing runs. SPEC §15.3 asks for sync in a separate low-privilege process; today it runs inside the app. Decide how the app runs sync, then update SPEC to match. No background process.

## Sync

- Keep a connection to a peer open between syncs, instead of dialing
  again each time (PLAN.md 10G, idea 4). Skipped for now: on a big
  journal, many long-lived connections could fill the connection tables
  of NATs and stateful firewalls. Dialing costs little next to the sync
  itself today. Measure before trying again.
- Show each peer's score on the info page, if people want to see it.

  ## Build

- One test program per crate. Each file in a crate's `tests/` folder
  builds as its own program (146 in all), which makes `target/` big and
  linking slow. Merge each crate's tests into one program, with the old
  files as modules: 146 programs become 7. Until then, run `cargo clean`
  (in the repo and in `fuzz/`) after each merged PR.

## More platforms

Today a release builds the desktop app for Linux and Windows.

- Mac: Tauri builds for Mac too. Apple asks for a paid developer
  account to sign the app, or Mac users see a warning and must allow
  it by hand.
- iPhone and Android: Tauri can build phone apps, but phones can't
  keep syncing in the background the way a desktop can. Work out how
  a phone takes part (maybe sync only while open, like the desktop).
- Installers (.msi, .deb, AppImage) instead of plain program files.
- Code signing on Windows, so SmartScreen doesn't warn on first run.
- Ship the license notices of the libraries we use (for example with
  `cargo-about`).
- Build the app with Tauri's `custom-protocol` feature. Today releases
  are Tauri "dev" builds. They work only because `tauri.conf.json` has
  no `devUrl`; adding one would give released apps a blank window.

## Post-quantum cryptography review

Do this before version 1.0, since 1.0 is when the formats stop changing. Start with the network connection: iroh's key exchange may not be post-quantum yet, so private journals' traffic could be recorded now and read later. Entry signatures can switch later through the `alg` field.

Review Journal's cryptographic design against the NSA's [Immediate Actions: Push Toward PQC](https://media.defense.gov/2026/Dec/01/2004039413/-1/-1/0/CSA_Immediate_Actions_Push_Toward_PQC.PDF) and [Executive Order 14412, Securing the Nation Against Advanced Cryptographic Attacks](https://www.federalregister.gov/documents/2026/06/25/2026-12909/securing-the-nation-against-advanced-cryptographic-attacks), along with current NIST PQC standards and guidance. Treat these as technical inputs to the project review, not as a claim that Journal is subject to federal requirements.

Inventory and assess each cryptographic use, including Ed25519 signatures, BLAKE3 hashing and key derivation, BIP39 seed handling, and iroh's QUIC/TLS transport security. Check algorithm identifiers and versioning, signed historical data, device and root key rotation, network key establishment, and the implications of future end-to-end encryption. Evaluate standardized PQC or hybrid options for security, interoperability, wire and storage size, performance, and a safe migration path for existing journals.

Done when:

- The inventory and assessment are documented, with risks and recommendations for each use.
- The review concludes whether changes are needed; if so, it includes a migration plan that preserves verification of existing data and avoids downgrade or algorithm-confusion risks.
- Required design or implementation follow-up is added to the plan with compatibility tests and updated test vectors identified.
