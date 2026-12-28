# TODO

A personal remote desktop: Windows host, Windows and Ubuntu client, over Tailscale. Spec: [docs/PLAN.md](docs/PLAN.md), cited as `§`. Delete finished items.

**Status:** remote control from a Windows client works. Stage 1 (0.1.6) and Stage 2 (not released yet) wait for the owner's try-out.

**Tags:** `[design]` owner approves a choice first. `[alone]` nothing runs beside it. `after:` needs that item merged. `(?)` unclear, best guess given.

**Stages run in order.** Each ends with an owner try-out; stop until the owner confirms.

## Rules for every item

Standing rules, not tasks.

- Follow §1 (goal, scope, simplicity) and §2 (no copied code, check current versions, propose before changing the plan, never claim untested hardware).
- Follow the owner's standards for tests, releases and agents in [CLAUDE.md](CLAUDE.md).
- Until Stage 4, rebuild the client by hand for each release.
- Never log keystrokes, clipboard contents, names of copied files, the host key or private keys.
- Give clear plain-English errors, not silent retries.
- Versions must match exactly: no code for other versions, protocol ranges or capability flags.
- Bound every network and pipe field. Malformed data never causes a panic.
- Never disable UAC, the lock screen, Defender or the firewall, or store the Windows password. Add only the one firewall rule needed. Do not bypass anti-cheat.
- The host key and the update signing key are different, and neither is ever committed.

## Stage 1: Functionality

Built for Windows and published in 0.1.6. The video was tried between two computers; what is listed here was not. Keep OS-dependent code in its own files for Ubuntu.

- Owner try-out, then stop.
  Sound: laptop sleep and wake. (Clean and in time for 3 minutes: passed. Headphones: skipped, the owner assumes it works.)
  After the next release: the host's volume and mute change nothing on the client, and sound goes on when the host's sound device changes.
  Also after it: minimize windows on a mostly still desktop with `--stats` on. In 0.1.6 that stuttered (delay up to 1.6 s) and a video did not. The rate no longer rises untested, which helped in simulations, but those never showed more than 0.4 s, so there may be another cause.
  `--overlay` shows the statistics on the picture: readable, no cost in smoothness, and says direct or relayed correctly.
  `--hardware-decoding`: right colours, and compare the delay and battery use. Software is the default, because it was 2 to 3 ms faster up to about 8 Mbps.
  Client window: first start asks only for the address, since the key is saved. Size, place, focus and mouse pointer from menu to session and back, also after a lost one. Text at the laptop's scaling. Volume, *Take over*, *Cancel*. `--stats` in the usual terminal, where the prompt now returns at once. A shortcut with a wrong host shows a message.
  Hotkeys: immersive on, Alt+Tab, Alt+Shift+Tab, Alt+Esc, Alt+F4, Win alone and with Tab, D, E, R, V, arrows and Shift+S, Ctrl+Esc, Ctrl+Shift+Esc and Print Screen act only on the host; off, only on the client. Ctrl+Shift+I always toggles, no stuck key.
  Volume and mute act once, on the client. Play/pause, stop, next, previous act once: host with the mode on, client with it off.
  Clipboard, both ways: text with accents, emoji and lines, about 1 MB, and too much; pictures from Snipping Tool, a browser, Paint and Office; Excel cells stay text; a password is not sent; a large picture while typing.
  Host: sound and clipboard start at sign-in, stop at sign-out, follow a user switch.

## Stage 2: Advanced systems

Built and merged after 0.1.6, not in a release yet. Never tried on two computers or with the real clipboard.

- Owner try-out, then stop: files both ways, the long-paste question, screenshots.
  Files, both ways, Explorer to Explorer: one, several, a folder; Explorer stays usable. Cancel a large paste; disconnect and close the client during one: an error, no half file. Copy text and watch video during one. Disconnect after copying: paste goes away, normal copying still works.
  Small files, both ways: paste into the usual chat apps. Large ones: the question comes once per paste, in front, on the pasting computer. Cancel it for a folder copied in Explorer and pasted with Ctrl+V: no error box, no empty folders.
  Screenshot: Win+Shift+S in immersive mode pastes on the client as a picture (Paint, Office, chat apps) and as a file (Explorer). If only as a picture, the host did not recognise the Snipping Tool: fix the program names in `crates/clipboard/src/windows/snip.rs`.

## Stage 3: Performance

Measure before and after each change.

- Improve smoothness where statistics show a problem.
  Done when 1080p60 adds at most about 40 ms to round-trip time, is usable at 2% loss and recovers within 1 s of a dropout. Weak spots: first 5 s at 0.5 Mbps, 100 ms+ delay jumps, untried 720p and 540p, maybe a freeze while dragging the window.

- Owner try-out, then stop.
  Also double-click `WR-Connect-Setup.exe` on a real PC: the SmartScreen warning, Start menu entry, installing over an old version, and uninstalling from *Installed apps*.
  With the release after that one: the installed client updates itself and goes on connecting. Watch whether its window comes to the front. Do this before anyone else relies on it.
  With a newer client than the host: *Updating the host...*, then it connects by itself.
  Reconnecting: restart the host during an immersive session; laptop sleep and wake; Wi-Fi off for 30 s; a key held while the connection drops; *Cancel*; no reconnect after somebody takes over.
  Host awake: with a short display timeout, the display stays on while connected, also at the lock screen, and an off display comes on when connecting (Windows does not promise that). Sleep from the Start menu still works.
  Session menu: with a video playing, open it from the title bar and its icon, in a normal and a maximised window, and with Ctrl+Shift+M in immersive mode; no key stuck after closing. Mute leaves Windows' volume alone and survives a reconnect. Dragging, double-click to maximise and Alt+F4 still work.
  Game mouse, in a real game: slow and fast turns, clicking while turning, the game's own menu shows the pointer, Alt+Tab away and back without a jump, also maximised and immersive.

## Stage 4: Quality of life

### Client window and menus

- Make Ctrl+Alt+Del (`SendSAS`) and host lock work from the menu; the installer sets the policy that allows it and tells the owner.

### Guests

Other people reach the owner's host. The owner's wish (2026-12-27): install WR-Connect, sign in to Tailscale, enter a key from the owner, connect, and nothing else. Fewer steps are better.

- Connect a guest with one invite from the owner.
  Design approved 2026-12-27, speed test passed (as fast as normal Tailscale at 15 Mbps). A small Go program beside the client joins the tailnet with `tsnet` and relays UDP; no account, no other install. The invite holds the host's address, the shared host key, and a Tailscale key that works once and joins the guest's client as a tagged device that may reach only the host's port. Done when a PC without Tailscale goes from download to connected with only the invite.
  An invite is a secret: it expires, works for one computer, and is never logged.
  Still to try: over 15 Mbps, other networks, a PC that never had Tailscale, *Cancel* at Windows' firewall question.
- Owner, together with Claude and while near the host: change Tailscale's access rules so that guests reach only the host's port, and decide whether the host may reach the owner's other devices. Before the first guest.
- Decide what happens when a second person connects while someone is on the host, and show who is connected. `[design]`
  The host is a PC that several people share. All use the one host key and may do everything: no guest keys, limits or roles (owner, 2026-12-27). Removing one person means a new key for all. The client window will offer *Take over* or *Cancel* to anyone with the key (approved).

### Ubuntu client

- Set up building on Ubuntu and, once the owner agrees, install what SDL3 and FFmpeg need. Done when the client builds and connects there. The laptop's WSL has no distribution; the other choice is the owner's Ubuntu computer.
- Bring sound, clipboard and immersive mode to Ubuntu. after: Set up building on Ubuntu
  Wayland may allow clipboard access only with focus, so also sync on focus. Explain it when GNOME refuses to inhibit shortcuts.
- Bring the file clipboard and screenshots to Ubuntu. after: Bring sound
  Its file manager takes only real files, which small files already are. `(?)` For the rest, on paste, ask if needed, download to a temporary folder and hand over paths; first check it does not request them before the paste.
- Add VA-API decoding with software fallback (NVIDIA may lack VA-API). after: Set up building on Ubuntu
- Package the Ubuntu client as a self-contained folder in the user's home, with updates, built by GitHub Actions if the laptop cannot, third-party actions pinned to exact commits. after: Set up building on Ubuntu

### Relying on it with nobody at the host

Until connecting before sign-in is confirmed, WR-Connect must not be the owner's only way in.

- Owner: run the 0.1.6+ installer once at the host (the keeper cannot update itself) so it checks for updates every minute, not every 15. Done when the next release is installed within about 2 minutes. Use the installer of the next release, which also checks Tailscale: see that it reads *Run unattended* and the key's expiry correctly. keeper.log does not repeat a check that found nothing.
- Owner test at the host: connecting after a restart works (2026-12-27). Still open: whether that also works at the login screen before anyone signs in, whether an update check succeeded before sign-in, and removing the proof ([docs/HOST.md](docs/HOST.md)).
- Let a host update replace the keeper and its public keys, restoring the old one if the new fails. Done when the install test passes on the GitHub runner. `[alone]`
  Design: `crates/update/src/contract.rs`. Until then these need an installer run.
- Give the owner a short summary of the host's security design and finish gaps: validate every message between roles; any dead role, service included, returns within 10 s. `[design]`
- Finish following login, lock and UAC screens, sign-in, sign-out and user switching. after: Give the owner a short summary
- Write the owner's host setup guide. Done when it covers every host risk in §13 and keeping another way in.

### Heavy tests

Do last, or when the owner asks.

- Add one local script that runs the client's checks (format, lints, tests) on Windows and Ubuntu. No new GitHub workflow.
- Prove both updaters reject a bad signature, bad hash and older version, and that a broken release rolls back on each side.
- Full owner test, then stop.
  Each client OS: 15 min of use and 30 of sound, no crash, growing delay or stuck keys, including pulling the network cable with a key held.
  Input: Right Ctrl, Right Alt/AltGr, Print Screen, Pause, numpad, arrow and media keys, side buttons, both scroll directions, drags leaving the window, display scaling.
  Video: resolution change, HDR on and off, display sleep, full-screen program in front on the host, bad Wi-Fi.
  Hands off the host: restart it from the client and sign in, lock and unlock, approve UAC, control an admin app, send Ctrl+Alt+Del, reinstall remotely. Do the first restart while nearby.
  Updates: one release updates host and clients with no extra click on *Connect*, even with nobody signed in.

## Postponed, only when the owner asks

- Ask a second client with the key whether to take over, and disconnect the first with a clear message, releasing held keys.
- Add the host tray icon (§9): status, show key, new key, logs, stop service. Show or new key needs admin approval; a new key disconnects all clients. Show when someone is connected, and why when Tailscale is down.
- Add fuzz targets for every network parser in `crates/protocol`. Done when a short run finds no panic.
