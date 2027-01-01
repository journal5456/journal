# Changelog

Newest first. Each release has a few highlights, then the smaller
changes. Keep each line short. New lines go under an
"## Unreleased" heading at the top; add it if it is missing.

## Unreleased

- App: use the app on more than one computer as the same person. On the
  new one, pick "Link to my other computer". On your main one, go to your
  own page and pick "Link another computer". They never have to be on at
  the same time. "Browse…" finds the files for you.
- App: no more "synced" when a peer answers but doesn't have the journal.
  The info page now says which peers you haven't synced with.
- Web: following a journal works when the data folder is a link, as it is
  with the systemd setup in HOSTING.md. If a later try fails for good,
  the log says why.
- App: before you turn off a device, it says what won't be kept.
- App: turning off a device keeps what it wrote in journals you put away.
  It also works while sync is down, and tells you others don't know yet.

## 0.1.2

- Invite links now also name up to 3 peers you have synced with, so
  friends can join while your computer is off. You can still name only your computer.
- If a join fails, it now tells you what a peer said, even if other
  peers were off.
- Updated the library that cleans the HTML in posts.

## 0.1.1

- App: a softer look, with round corners, a card for the open post,
  pill buttons, and gentle hover. Works with every theme.
- App: click the empty space on the left of an open post to close it.
- App: a new icon, a purple "J" drawn like a sigil.
- Windows: other programs can read a journal file while it is open.

## 0.1.0

The first release. It is for testing, not real use yet.

### Highlights

- Desktop app for Linux and Windows: join journals, post, comment,
  star, moderate, invite, and fork.
- Images in posts. Links are checked before they are added. Readers
  load each image with a click, or turn on auto-show.
- Web gateway, `journal-web`: read journals in a browser, and sign up,
  join, or post if the journal allows.
- Sync over the network, or by passing a file around.
- Color themes: Dark, Light, and Nord.

### Also new

- `journal`, a command-line tool for testing.
- Bring an identity made on a website into the app.
- Block peers that misbehave or flood. Set network limits in the
  Advanced drawer.
- Catching up on a big journal is fast, and seeds get far fewer syncs.
- Sort comments.
- See the version with `--version`, or in the Advanced drawer.
