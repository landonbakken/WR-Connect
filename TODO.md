# TODO

WR-Connect, a personal remote desktop: a Windows host and a client for Windows and Ubuntu, over Tailscale. The full plan, including the owner's setup and decisions, is in [docs/PLAN.md](docs/PLAN.md); `§` numbers below point to its sections. Finished items are deleted from this file, so the plan is where the full spec stays.

**Status:** remote control from a Windows client over Tailscale works, and the video is good enough for now (0.1.4). On 2026-12-26 the owner replaced the old milestones with the four stages below. Next is sound, in Stage 1.

**Tags:** `[design]` needs the owner's approval on a choice first. `[alone]` can't run beside other work. `after:` needs that item merged first. `(?)` is unclear; the text holds the best guess.

**Stages run in order.** Each ends with a short owner try-out. Stop there, and do not start the next stage until the owner confirms.

## Rules for every item

These are standing rules, not tasks.

- **Goal (§1):** let the owner control one main Windows PC from their other computers with low-latency video, keyboard, mouse, sound, a strong immersive mode and clipboard sync. There is no server other than the host.
- **Simplicity is a requirement (§1):** when a choice is unclear, pick the one with fewer settings and less code.
- **Must have (§1):** 1080p60 hardware-encoded H.264; keyboard and mouse only; host sound on the client; full access after a restart, at login and lock screens and at UAC prompts with nobody at the host; immersive mode with one toggle hotkey; two-way clipboard for text, images and files; entering the host's key once per client, then one-click connect; required automatic updates of host and client from one GitHub release.
- **Out of scope unless the owner asks (§1):** multiple monitors, gamepads, touch, pen, microphone, file transfer other than copy and paste, accounts, web interface, relay server, NAT traversal, Linux host, more than one client at a time.
- **Later, not now (§1):** a Mac client. Do not build it yet, but avoid choices that would make it hard to add.
- Do not copy code from Sunshine, Moonlight, Parsec or their forks. General-purpose libraries are fine (§2).
- Check current versions and docs for every crate and OS API before using it. The plan names libraries, not verified versions (§2).
- If a choice in the plan proves wrong, explain why and propose a replacement before changing it (§2).
- Never claim something was tested on hardware you cannot access. Say what was only compiled (§2).
- Keep tests light for now: small automatic tests for new code, and no new stress, fuzz or long-running tests. Statistics wait for Stage 3 (owner, 2026-12-26).
- Host and client versions must match, so each release also needs the client rebuilt by hand until Stage 4 updates it.
- Never log keystrokes, clipboard contents, names of copied files, the host key or private keys (§2).
- Prefer clear errors in plain English over silent retries (§2).
- Versions must match exactly. No code for older or newer versions, no protocol ranges, no capability flags (§5).
- Every network and pipe field has a bounded length, and malformed data never causes a panic (§5).
- Do not weaken Windows: never disable UAC, the lock screen, Defender or the firewall, and never store the Windows password. Add only the one firewall rule needed (§13).
- Do not try to bypass anti-cheat. Protected video showing black is expected (§13).
- The name is WR-Connect, kept in one constant.
- The host key and the update signing key are different things, and neither is ever committed.

## Stage 1: Functionality

Windows client first. Ubuntu follows in Stage 4, so keep code that depends on the OS in its own files.

### Sound

- Add the user helper: a host role that main starts as the signed-in user, for sound and clipboard. Done when it starts after sign-in, ends at sign-out, is restarted if it dies, and video works without it. `[alone]`
  Main talks to it over the same kind of restricted named pipes as the session agent, and checks its messages. It follows the user who has the monitor.
- Capture what the host plays with WASAPI loopback in the user helper, encode it as Opus and send it as datagrams. after: Add the user helper
  48 kHz stereo, about 128 kbps, 10 ms packets with sequence numbers and timestamps. Follow changes of default device and format. No data during silence counts as silence, not an error. Reserve its bandwidth before setting the video bitrate. The host's speakers keep playing.
- Play the sound on the client with a 30-60 ms adaptive buffer and Opus loss concealment. Done when a video on the host plays cleanly and in time, and the delay does not grow. after: Capture what the host plays
  Correct clock drift gradually. Stay within about 80 ms of the picture, but never delay the picture for sound.

### Clipboard

Everything on the clipboard works both ways, host to client and client to host: text, images, and files in Stage 2.

- Sync clipboard text both ways while connected, Unicode up to 1 MB. Done when copying on either computer and pasting on the other works without loops. after: Add the user helper
  Use a content hash and origin marker to prevent loops. Lowest priority, so it never delays input. Skip items that password managers mark as private. Say so when something is too large.
- Sync clipboard images both ways as PNG, up to 20 MB each. Done when a large image causes no input lag. after: Sync clipboard text
  Check the decoded dimensions before allocating memory.

### Hotkeys

- Add immersive mode: fullscreen, mouse confined, and system shortcuts sent to the host. Done when the shortcuts below act on the host only and Ctrl+Shift+I always gives control back. (§7)
  To the host: Alt+Tab, Alt+Shift+Tab, Alt+Esc, Alt+F4, Win alone, Win with other keys (Tab, D, E, R, V, arrows, Shift+S), Ctrl+Esc, Ctrl+Shift+Esc and Print Screen.
  Ctrl+Shift+I toggles it and is never sent. On by default when connecting; remember the last choice. Each toggle releases all held keys and shows a message for about 2 seconds with the hotkey. When off, these shortcuts stay on the client.
  Windows does not let a program take Win+L or Ctrl+Alt+Del. Those come with the session menu in Stage 4.
- Make the volume up, volume down and mute keys change only the client's volume. `(?)`
  Best guess: that is the sound the owner hears, and the host's speakers stay as they are. Today the keys may act on both computers. Check that sound still arrives when the host itself is muted.
- Make play/pause, stop, next and previous act on the host only while immersive mode is on. after: Add immersive mode

- Owner try-out, then stop: sound, text and images both ways, and the hotkeys above.

## Stage 2: Advanced systems

### File clipboard

Works both ways. The estimated transfer time decides what happens:

| Estimated time | What happens |
|---|---|
| Less than 1 second | Sent as soon as it is copied, and pasted from a local copy |
| 1 to 5 seconds | Sent when pasted |
| More than 5 seconds | Asks when pasted, then sent |

- Copy files and folders on one Windows computer and paste them in a folder on the other, in both directions. Done when files, several at once and a folder arrive where they were pasted. (§8)
  Copying sends only names and sizes. The contents are sent when the owner pastes, straight to that place, with Windows' own progress window and Cancel. Offer them as Windows "virtual files" (`CFSTR_FILEDESCRIPTORW` and `CFSTR_FILECONTENTS`), with async copying so Explorer does not freeze.
  The other side asks for a file by its number in the current offer, never by a path. Refuse unsafe names, such as `..`, absolute paths and reserved names. If the connection ends, the paste fails with a clear message and leaves no half file.
  Send in small pieces at the lowest priority, so input, sound and video stay good.
- Send a copy that would take less than 1 second right away, into the other computer's temporary folder, and put those real files on its clipboard. Done when a small file copied on either computer pastes into the owner's chat apps on the other. after: Copy files and folders
  This is for programs that accept only real files on disk. Time is for everything copied together, measured as in the next item. Change the other clipboard only once all files have arrived, and drop the transfer if something else is copied first. If it takes much longer than expected, offer the files as virtual files instead.
  Only that user can read the folder. Delete these files after 7 days, but never those still on the clipboard. Skip items marked as private.
  Known limit: larger files still cannot be pasted into programs that accept only real files. Paste them into a folder first.
- Ask before a paste that would take longer than 5 seconds. after: Copy files and folders
  Time is total size divided by the current speed, for all files together. Use the speed measured on this connection in that direction: the last transfer, or the connection's own estimate before the first one. This includes Tailscale and the internet, which Wi-Fi speed does not.
  Ask once per paste, on the computer where the owner pastes, before anything is sent: "3 files, 850 MB, about 1 min 10 s. Paste?" with *Paste* and *Cancel*. Cancel leaves nothing behind.

### Advanced screenshot

- Make Win+Shift+S in immersive mode take the screenshot on the host and put it on the client's clipboard at full quality. Done when it can be pasted on the client both as a picture and as a file. (§8) after: Sync clipboard images, Add immersive mode
  Use the picture that the host's Snipping Tool puts on the clipboard, sent as lossless PNG and not taken from the video.
  A path on the host means nothing on the client. So the client saves the PNG in the same temporary folder as small copied files and puts both the picture and that file on its clipboard. It then pastes into chats and documents as a picture, into folders as a file, and into a terminal as a path that works.
  Treat a picture as a screenshot only when it comes from the Snipping Tool. Other copied pictures stay ordinary pictures. Try it in the owner's usual programs, since each chooses between picture and file itself.

- Owner try-out, then stop: files both ways, the question before a long paste, and screenshots.

## Stage 3: Performance

Measure before and after each change.

- Add packet loss to `--stats`, then show the statistics over the picture, turned on with a client option until the session menu exists.
  FPS, bitrate, round-trip time, loss, encode time, decode time, estimated total latency, decoder in use, and direct or relayed from `tailscale status --json` when available. Show a small notice when relayed.
- Add hardware decoding: D3D11VA on Windows, falling back to software automatically if it fails. after: Add packet loss
- Improve smoothness where the statistics show a problem. after: Add packet loss
  Targets: no more than about 40 ms added to the network round-trip time at 1080p60; usable at 2% packet loss; recovered within 1 second after a brief dropout.
  Known weak spots: the first 5 seconds when connecting at 0.5 Mbps, and links whose delay jumps by 100 ms or more. Not yet tried on a real link: the 720p and 540p sizes. Also check whether the picture freezes while the window is dragged.
- Add forward error correction only if measurements show it helps. `[design]`

- Owner try-out, then stop.

## Stage 4: Quality of life

### Client updates

- Package the Windows client with its libraries and add it to the release command. If any build fails, publish nothing. Signing stays on the laptop.
- Update the client before connecting, at launch and on *Connect*, with no skip option. Done when it restarts and continues the connection by itself. (§10) after: Package the Windows client, Build the client window
  Show a simple progress screen. Install per user without administrator rights. If GitHub cannot be reached within 5 seconds, try to connect anyway; the exact version check still applies.
- Keep the client's previous version and restore it if the new one does not start correctly. Done when a deliberately broken build rolls back. after: Update the client
- Handle version mismatches. after: Update the client
  Older client: update, then reconnect. Older host: show "Updating the host", ask it to update, and retry for up to 3 minutes. If the host failed or rolled back, show the reason and a *Try again* button. Only the version check and "update now" are allowed between mismatched versions, and only after the host key check.
- Finish host updates: do not check during a session, check at once when a client with the host key asks, and report a rollback to the client.
  A client request only means "check now" and can never supply a file, URL or version.
- Update the owner's guide for client installs, including SmartScreen and Smart App Control. after: Package the Windows client

### Client window and menus

- Build the client window with `egui` inside the SDL3 window: saved host, *Connect*, a place to enter the host key once, and Settings. `[design]`
  Save the key in a file only that user can read; today the owner makes that file by hand. Settings has only quality (Low 8, Balanced 20, High 40 Mbps), volume, clipboard sync, start in immersive mode and update status. Store config as a readable file in the normal per-user folder.
- Add a small session menu, shown when immersive mode is off: send Ctrl+Alt+Del, lock the host, desktop or game mouse, statistics, mute, and disconnect. `[design]` after: Build the client window
- Make Ctrl+Alt+Del (`SendSAS`) and locking the host work from the session menu. after: Add a small session menu
  The installer sets the Windows policy that lets services simulate Ctrl+Alt+Del, after telling the owner.
- Add game mouse mode: relative motion with the pointer locked, switched only from the session menu and never automatically when the host cursor hides. after: Add a small session menu
- Reconnect automatically after an unexpected disconnect: keep the last frame dimmed and retry until the owner cancels. Done when it survives a host restart.

### Host comfort

- Keep the host awake, with its display on, while a client is connected.
- Add the host tray icon with status, show key, make new key, open logs and stop service.
  Showing or replacing the key needs administrator approval. A new key disconnects any client and shuts out every computer until it is entered there. Show clearly when someone is connected. Say why when Tailscale is not running.
- Ask a second client with the key whether to take over, and disconnect the first with a clear message. Held keys are released on takeover.

### Ubuntu client

- Set up building on Ubuntu, and install what SDL3 and FFmpeg need, after the owner agrees. Done when the client builds and connects there.
  WSL on the laptop has no Linux distribution; the other choice is the owner's Ubuntu computer.
- Bring sound, clipboard and immersive mode to Ubuntu. after: Set up building on Ubuntu
  Wayland may allow clipboard access only with focus, so also sync when the client gains focus. Explain it when GNOME refuses to inhibit shortcuts.
- Bring the file clipboard and screenshots to Ubuntu. after: Bring sound
  Ubuntu's file manager takes only real files. Small files already work that way. Best guess for the rest: on paste, ask if needed, download to a temporary folder and hand over those paths. Check first that the file manager does not ask for them before the owner pastes. `(?)`
- Add VA-API decoding, falling back to software. NVIDIA on Ubuntu may lack VA-API. after: Set up building on Ubuntu
- Package the Ubuntu client as a self-contained folder in the user's home, with updates, built by GitHub Actions if the laptop cannot. Pin third-party actions to exact commits. after: Set up building on Ubuntu

### Relying on it with nobody at the host

Until the restart test passes, WR-Connect must not be the owner's only way into the host.

- Owner test, whenever they are at the host: restart it with the proof running, and remove the proof afterwards. The steps are in [docs/HOST.md](docs/HOST.md).
  Already shown: the host updates itself, and the UAC prompt and lock screen work with hardware encoding. Done when an update check succeeded before sign-in after a restart, and the proof's result is clear for the login screen.
- Let a host update replace the keeper, including its public keys, and restore the old keeper if the new one does not run. Done when the install test passes on the GitHub runner. `[alone]`
  Designed in `crates/update/src/contract.rs`. Until it exists, a keeper fix or new signing keys need an installer run on the host.
- Give the owner a short summary of the host's security design, and finish what is missing: every message between roles validated, and any role that dies back within 10 seconds, the service included. `[design]`
- Finish following the login, lock and UAC screens, sign-in, sign-out and user switching. after: Give the owner a short summary
- Extend the host installer to check Tailscale setup: *Run unattended* is on, and how to disable key expiry.
- Write the owner's host setup guide covering the known risks in §13. after: Extend the host installer
  Powered-off monitor (leave it on or use an HDMI dummy plug). BitLocker PIN, BIOS password and boot menu cannot be controlled; BitLocker may ask for a recovery key after firmware changes. The program cannot wake a sleeping or powered-off host: disable sleep on AC power and enable power-on after an outage in the BIOS. Check that the network connects before sign-in; Ethernet is preferred. Keep another way in until several real updates have succeeded.

### Heavy tests

Put off by the owner on 2026-12-26. Do these last, or when they ask.

- Add fuzz targets for every network parser in `crates/protocol`. Done when a short fuzz run finds no panic.
- Add a CI workflow: host on Windows, client on Windows and Ubuntu, with formatting, lints and tests, plus one local script that runs the same checks.
- Prove both updaters reject a bad signature, a bad hash and an older version, and that a broken release rolls back on each side.
- Full owner test, then stop.
  15 minutes of use and 30 minutes of sound on each client OS with no crash, growing delay or stuck keys, including pulling the network cable while holding a key.
  Keys and mouse: Right Ctrl, Right Alt/AltGr, Print Screen, Pause, numpad, arrow and media keys, both side buttons, both scroll directions, drags that leave the window, and display scaling.
  Video: resolution change, HDR on and off, display sleep, a full-screen program in front on the host, and bad Wi-Fi.
  With nobody touching the host: restart it from the client and sign in, lock and unlock it, approve a UAC prompt, control an administrator app, send Ctrl+Alt+Del, and reinstall through a remote session. Do the first restart while physically near the host.
  Updates: one release updates the host and clients, and *Connect* needs no extra click, including with nobody signed in to the host.
