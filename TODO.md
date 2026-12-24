# TODO

Personal remote desktop: a Windows host and a client for Windows and Ubuntu, over Tailscale. The original plan is in [docs/PLAN.md](docs/PLAN.md); `§` numbers below point to its sections. Finished items are deleted from this file, so the plan is where the full spec stays.

**Status: planning only. Do not start any build work until the owner says so.**

**Tags:** `[design]` needs the owner's approval on a choice first. `[alone]` can't run beside other work. `after:` needs that item merged first. `(?)` is unclear; the text holds the best guess.

**Milestones are gates.** Sections run in order. Each ends with an owner test item. Stop there, hand over the manual test list, and do not start the next section until the owner confirms.

## Rules for every item

These are standing rules, not tasks.

- **Goal (§1):** let the owner control one main Windows PC from their other computers with low-latency video, keyboard, mouse, sound, a strong immersive mode and clipboard sync. There is no server other than the host.
- **Simplicity is a requirement (§1):** when a choice is unclear, pick the one with fewer settings and less code.
- **Must have (§1):** 1080p60 hardware-encoded H.264; keyboard and mouse only; host sound on the client; full access after a restart, at login and lock screens and at UAC prompts with nobody at the host; immersive mode with one toggle hotkey; two-way clipboard for text and images; one-time pairing, then one-click connect; required automatic updates of host and client from one GitHub release.
- **Out of scope unless the owner asks (§1):** multiple monitors, gamepads, touch, pen, microphone, file transfer, accounts, web interface, relay server, NAT traversal, Mac support, Linux host, more than one client at a time.
- Do not copy code from Sunshine, Moonlight, Parsec or their forks. General-purpose libraries are fine (§2).
- Check current versions and docs for every crate and OS API before using it. The plan names libraries, not verified versions (§2).
- If a choice in the plan proves wrong, explain why and propose a replacement before changing it (§2).
- Never claim something was tested on hardware you cannot access. Say what was only compiled (§2).
- Never log keystrokes, clipboard contents, pairing codes or private keys (§2).
- Prefer clear errors in plain English over silent retries (§2).
- Versions must match exactly. No code for older or newer versions, no protocol ranges, no capability flags (§5).
- Every network and pipe field has a bounded length, and malformed data never causes a panic (§5).
- Do not weaken Windows: never disable UAC, the lock screen, Defender or the firewall, and never store the Windows password. Add only the one firewall rule needed (§13).
- Do not try to bypass anti-cheat. Protected video showing black is expected (§13).
- Keep the program name in one constant (working name `remotedesk`).

## Decisions needed from the owner

Delete each line once answered, and update the plan and the affected items.

### Unclear or conflicting in the plan

- Confirm whether a Mac client is wanted: §1 lists Mac as a client, but "Out of scope" excludes it and no Mac build is planned. (?) Guess: no Mac.
- Get the host's facts: GPU, laptop or desktop, monitors and resolution, Windows version, BitLocker PIN, Ethernet or Wi-Fi.
- Get the Ubuntu version and desktop in use. Ubuntu 25.10 and later have no GNOME X11 session, so M2's X11 test may only apply to 24.04 or another desktop. (?) Guess: test only what the owner runs, and keep X11 best-effort through SDL3.
- Choose the final name before M3: it ends up in the service name, `ProgramData` path and firewall rule, which are awkward to change once installed. The repo is WR-Connect but the plan says `remotedesk`. (?) Guess: "WR Connect" / `wr-connect`.
- Confirm that a public source repo is fine, since updates need a public release repo. (?) Guess: this repo goes public at M5.
- Confirm that CI may stay unrun until a GitHub remote exists. (?) Guess: write the workflow in M1, plus one local script that runs the same checks.
- Define the Low / Balanced / High quality settings, which the plan names but never describes. (?) Guess: Low 720p60 up to 8 Mbps, Balanced 1080p60 up to 20 Mbps, High native size up to 1440p60 and 40 Mbps.

### Suggested changes to the plan

- Approve a way out when a host update rolls back: with exact version matching and forced client updates, a rolled-back host would refuse the updated client, locking the owner out until a new release. (?) Guess: the client keeps its previous version and reopens it when a paired host reports a rollback.
- Approve moving the UAC and login screen proof from M3 to before M1, since the whole project depends on it.
- Approve moving basic statistics to M1 (its "no growing delay" test needs numbers) and basic reconnecting to M2 (§9, M3 and M5 rely on it, but it is listed in M6).
- Approve retrying until cancelled after a disconnect, instead of for 30 seconds, because a host restart usually takes longer.
- Approve changing Ctrl+Alt+Shift+Del: a Windows client may open its own security screen for it. (?) Guess: Ctrl+Alt+Shift+End, after testing the original on a real client.
- Approve adding the full set of held keys to each input heartbeat, so a key still held after a 1-second dropout is pressed again.
- Choose whether to buy code signing. Unsigned programs can trigger SmartScreen or Defender, and Smart App Control blocks them with no per-app exception. (?) Guess: start unsigned and check whether Smart App Control is on for each PC.
- Choose where the update key lives. In GitHub Actions secrets, a hijacked GitHub account could run code as SYSTEM on the host. Signing on the owner's PC avoids that, but adds one command per release. (?) Guess: keep the plan's choice, plus a manual approval step on the signing job.
- Approve compiling in a second, offline backup public key, so losing the main key does not end automatic updates.
- Choose the pieces the plan leaves open: client interface toolkit and host installer. (?) Guess: `egui` inside the SDL3 window, and a host `.exe` that installs itself rather than a separate installer tool.
- Choose AppImage or a self-contained folder for Ubuntu. (?) Guess: the folder, because it is easier to update, roll back and use with the system's VA-API drivers.

## M1: Video and basic input

- Install the build tools after the owner agrees: Rust, the MSVC build tools, and what SDL3 and FFmpeg need. Done when an empty workspace builds on Windows and Ubuntu.
  Rust is not on the PATH of the laptop this list was written on.
- Create the Cargo workspace with `crates/protocol`, `crates/host` (Windows only) and `crates/client`, one shared version number and one name constant. Done when all three build. `[alone]` after: Install the build tools
- Define the message types and handshake in `crates/protocol`, with round-trip and malformed-message tests. `[design]` after: Create the Cargo workspace
  Control: reliable stream (handshake, settings, keyframe requests, stats). Input: reliable stream, highest priority, queued absolute mouse moves coalesced. Video and sound: datagrams. Cursor shape and state: reliable stream. Clipboard: reliable stream, lowest priority, never delays input. The version check comes first in a fixed format that never changes.
- Add video packetizing to `crates/protocol`, with tests for lost, duplicated and reordered packets. after: Define the message types
  Header: frame ID, packet index, packet count, flags, capture timestamp. Read the maximum datagram size from QUIC at runtime (Tailscale normally has a 1280-byte MTU) and never rely on IP fragmentation. Drop late frames, never queue them. Discard incomplete frames once newer ones arrive, then send a rate-limited keyframe request.
- Add fuzz targets for every network parser in `crates/protocol`. Done when a short fuzz run finds no panic. after: Add video packetizing
- Add a CI workflow: host on Windows, client on Windows and Ubuntu, with formatting, lints and tests. after: Create the Cargo workspace
- Write the host process design for the four roles and their named pipes, for M1 to follow even while it runs from an elevated console. `[design]` after: Create the Cargo workspace
  Service: SYSTEM, starts at boot, manages the other roles and installs updates, no network code. Network: low-privilege service account, QUIC, authentication, pairing, parsing. Session agent: SYSTEM in the active console session, capture, encoding, input. User helper: signed-in user, tray, clipboard, sound; video and input must work without it.
- Add the QUIC connection with `quinn` between host and client, using a manually configured test key that only works when a development flag is set. after: Define the message types
  Reject all input, video and clipboard messages until authentication completes. Make sure congestion control does not build up a queue of old video.
- Bind the host to one configurable UDP port on the Tailscale interface only, found with `tailscale ip -4` or by interface address, with LAN access as an explicit setting. after: Add the QUIC connection
  If Tailscale is not running, wait, retry and report why. The client accepts an IP address or a MagicDNS name.
- Capture the primary monitor in `crates/host` with DXGI Desktop Duplication. Done when capture recovers by itself from each interruption below. after: Create the Cargo workspace
  Recreate capture on `DXGI_ERROR_ACCESS_LOST`, resolution changes, HDR being on and display sleep. Get the cursor shape separately from the image.
- Convert BGRA to NV12 on the GPU (BT.709 limited range, signalled in the stream) and scale to at most 1080p at the native aspect ratio, without copying frames to the CPU. after: Capture the primary monitor
- Encode H.264 with Media Foundation hardware encoding behind an encoder trait, so a vendor encoder can replace it. Done when it sustains 1080p60. after: Convert BGRA to NV12
  Low-latency mode, no B-frames, no lookahead. Keyframes on connect, on request and after a resolution change. Start at 15 Mbps.
- Stop sending video when the screen is unchanged, apart from a few extra frames after motion so text sharpens, and send a heartbeat so a still screen is not seen as a dead connection. after: Encode H.264
- Decode H.264 in the client with FFmpeg software decoding (LGPL build, dynamically linked) behind a decoder trait. It stays as the permanent fallback. after: Add video packetizing
- Show video in an SDL3 window, scaled to fit with letterboxing, with at most one decoded frame waiting and always the newest shown. after: Decode H.264
- Send keys as USB HID usages (SDL scancodes) and inject them on the host with `SendInput` scancodes, including extended keys. The host's layout decides the character. after: Add the QUIC connection
  Automated tests cover the key mapping. Check Right Ctrl, Right Alt/AltGr, Print Screen, Pause, numpad, arrow keys and media keys.
- Send absolute mouse positions, buttons and scrolling, with tests for letterboxing and display scaling. after: Show video in an SDL3 window
  Left, right, middle and both side buttons, plus vertical and horizontal scrolling with high-resolution deltas.
- Draw the cursor on the client using the host's cursor shape, and do not also draw it in the video. after: Send absolute mouse positions
- Release every held key and button on the host when the client loses focus, disconnects or sends no heartbeat for 1 second, with automated tests. after: Send keys as USB HID usages
  The client also sends an explicit release-all on focus loss. M2 adds the immersive toggle and takeover cases.
- Add a simulated network with delay, jitter and loss to the automated tests. after: Add video packetizing
- Owner test, then stop: hand over exact build, run and test instructions.
  Done when the owner can use the host from Windows and Ubuntu clients over Tailscale for 15 minutes with no crash, growing delay or stuck keys.

## M2: Pairing and immersive mode

- Generate a persistent key and self-signed certificate on each side at first run, and pin both after pairing (mutual TLS). Done when unknown clients can only attempt pairing.
  Store host keys and pairings under `ProgramData`, readable only by SYSTEM, administrators and the network role as needed. Client private keys are readable only by that user.
- Add pairing with an 8-character code using SPAKE2, bound to the TLS session through exported keying material. Tests cover expiry, wrong codes and reuse. `[design]` after: Generate a persistent key
  Codes expire after 2 minutes, one successful use or 3 failures. Never send the code or a plain hash of it. Starting a pairing needs administrator approval on the host. The RustCrypto `spake2` crate says it has never been independently audited, so review the options first.
- Remove the test key and its development flag. after: Add pairing
- Add the host tray icon with status, pair new computer, paired computers, open logs and stop service. after: Add pairing
  Show clearly when someone is connected. Say why when Tailscale is not running. Removing a paired client that is connected disconnects it immediately.
- Ask a second paired client whether to take over, and disconnect the first with a clear message. Held keys are released on takeover. after: Add pairing
- Build the client window: saved host, *Connect*, *Pair* and Settings. `[design]` after: Add pairing
  Settings has only quality (Low / Balanced / High), volume, clipboard sync, start in immersive mode and update status. Store config as a readable file in the normal per-user folder.
- Add immersive mode to the client, on by default when connecting and remembering the last choice. Done when it matches the table in §7.
  On: borderless fullscreen, mouse confined, and Alt+Tab, Win, Alt+F4, Ctrl+Esc and similar go to the host. Off: windowed or fullscreen, those shortcuts stay on the client and the mouse can leave. Other keys go to the host when focused in both. Show a message for about 2 seconds on each change with the hotkey to undo it. Toggling releases all held keys.
- Support shortcut grabbing on Ubuntu X11 and Wayland, and explain it to the user when GNOME refuses to inhibit shortcuts. after: Add immersive mode
- Add game mouse mode: relative motion with the pointer locked, switched only by hotkey and never automatically when the host cursor hides.
- Add all client hotkeys, handled locally. The final key is never sent, and the modifiers are released on the host. after: Add immersive mode
  Ctrl+Alt+Shift with I: immersive. M: desktop/game mouse. S: statistics. A: mute. Del: send Ctrl+Alt+Del. L: lock the host. Q: disconnect. Statistics, mute and Ctrl+Alt+Del get their real behavior in M6, M4 and M3.
- Check that Ctrl+Shift+Esc opens Task Manager on the host. after: Add immersive mode
- Keep the host awake, with its display on, while a client is connected.
- Owner test, then stop.
  Done when system shortcuts reach the host on Windows, Ubuntu X11 and Ubuntu Wayland, the hotkey always releases control, unpaired clients are rejected, and pulling the network cable while holding a key leaves nothing stuck.

## M3: Service, restart, lock screen and UAC

- Prove that capture, hardware encoding and input work on the UAC and login screens of the owner's PC with a small test program. If hardware encoding fails there, use a software encoder on those screens only.
- Give the owner a short summary of the security design before writing the full service. `[design]` after: Prove that capture
- Build the Windows service and split the host into its four roles, talking over named pipes restricted to the expected accounts. `[alone]` after: Give the owner a short summary
  Validate every message, since the network role handles untrusted data. Tests cover malformed messages between roles and restarting each role.
- Follow the active input desktop (normal, UAC, lock, login) in the session agent, reattaching capture and input when it changes. after: Build the Windows service
- Follow sign-in, sign-out, lock and user switching in the service, and move the session agent to the active console session. after: Build the Windows service
- Restart any role that dies, including the service itself. Done when killing any of them recovers within 10 seconds. after: Build the Windows service
- Send Ctrl+Alt+Del with `SendSAS` and add locking the host from the client hotkey. after: Build the Windows service
  The installer sets the Windows policy that lets services simulate Ctrl+Alt+Del, after telling the owner.
- Build a simple host installer and uninstaller that also runs silently and adds only the one firewall rule. `[design]` after: Build the Windows service
  The service always starts at boot. Setup tells the owner to turn on Tailscale's *Run unattended* option and checks that it is on. It also explains how to disable Tailscale key expiry for the host.
- Write the owner's host setup guide covering the known risks in §13. after: Build a simple host installer
  Powered-off monitor (leave it on or use an HDMI dummy plug). BitLocker PIN, BIOS password and boot menu cannot be controlled; BitLocker may ask for a recovery key after firmware changes. The program cannot wake a sleeping or powered-off host: disable sleep on AC power and enable power-on after an outage in the BIOS. The network must connect before sign-in; Ethernet is preferred. Keep another way in until M5 has passed and several real updates have succeeded.
- Owner test, then stop. Do the first restart test while physically near the host.
  Done when, with nobody touching the host: the owner restarts it from the client, reconnects at the login screen and signs in; locks and unlocks it; approves a UAC prompt and controls an administrator app without the session dropping; Ctrl+Alt+Del works; killing any role recovers within 10 seconds; and reinstalling through a remote session comes back by itself. Until this passes, tell the owner not to rely on this as their only way in.

## M4: Sound and clipboard

- Capture the host's default output device with WASAPI loopback in the user helper and encode it as Opus. Done when it follows changes of default device and format.
  48 kHz stereo, about 128 kbps, 10 ms packets with sequence numbers and timestamps. No data during silence counts as silence, not an error. Sound keeps playing on the host's speakers. Before sign-in no sound is expected; afterwards it starts without reconnecting.
- Play sound on the client with a 30-60 ms adaptive buffer and Opus loss concealment. Tests cover lost, late and reordered packets and clock drift. after: Capture the host's default output device
  Correct drift gradually so delay never grows. Stay within about 80 ms of video, but never delay video for sound.
- Add the client's own mute and volume, including the mute hotkey. after: Play sound on the client
- Sync clipboard text both ways while connected, Unicode up to 1 MB, using a content hash and origin marker to prevent loops. Tests cover loops and limits.
  Respect the Windows markers that tell monitoring apps to ignore an item. On Wayland, also sync when the client gains focus. Notify the user when something is too large. The client has an on/off setting.
- Sync clipboard images both ways as PNG, up to 20 MB each, checking decoded dimensions before allocating memory. Done when a large transfer causes no input lag. after: Sync clipboard text
- Owner test, then stop.
  Done when sound plays cleanly for 30 minutes on both client OSes with no growing delay, survives changing the output device and starts after a remote sign-in; and text (including emoji and multiple lines) and images copy both ways with no loops or input lag.

## M5: Automatic updates and releases

- Add the shared `UPDATE_REPO` constant ("owner/repo"), where an empty value disables update checks without an error. No GitHub token may be in either program.
- Write the shared updater checks: fetch the manifest, then verify its Ed25519 signature against a compiled-in public key, then the file size and SHA-256. Tests cover every rejection case. `[design]` after: Add the shared `UPDATE_REPO`
  Manifest URL: `https://github.com/OWNER/REPO/releases/latest/download/release-manifest.json`. It lists the version, and each package's file name, size and SHA-256; the signature is `release-manifest.json.sig`. Install only newer versions. Ignore drafts and prereleases. Never check, download or install during a session. Explain why an update was rejected.
- Package the Windows x64 host installer, the portable Windows x64 client with its libraries, and the Ubuntu x64 client (AppImage or a self-contained folder in the user's home). `[design]`
- Update the client before connecting, at launch and on *Connect*, with no skip option. Done when it restarts and continues the connection by itself. after: Write the shared updater checks
  Show a simple progress screen. Install per user without administrator or root rights. If GitHub cannot be reached within 5 seconds, try to connect anyway; the exact version check still applies.
- Update the host at service start, every 15 minutes while no client is connected, and when a paired client asks. after: Write the shared updater checks
  The network role downloads. The service copies the files to a folder only SYSTEM and administrators can write to, then does its own checks on that copy. A client request only means "check now" and can never supply a file, URL or version. Install silently with nobody signed in and accept connections again, normally within 60 seconds.
- Keep the previous version on both sides and restore it if the new one does not start correctly. Done when a deliberately broken build rolls back on each side. after: Update the host
  The host logs the reason, does not retry that version automatically and reports it to the client.
- Handle version mismatches, with tests in both directions and with GitHub unreachable. after: Update the client
  Older client: update, then reconnect. Older host: show "Updating the host", ask it to update, and retry for up to 3 minutes. If the host failed or rolled back, show the reason and a *Try again* button. Only the version check and "update now" are allowed between mismatched versions, and only from paired clients after certificate checks.
- Add a GitHub Actions release workflow on version tags that builds everything, runs tests, signs the manifest, uploads to a draft and publishes in one step. If any build fails, publish nothing. after: Package the Windows x64 host
  Keep the signing key in Actions secrets, never in the repo. Run the signing job only for tags pushed by the owner, never for pull requests. Pin third-party actions to exact commits.
- Write short owner instructions for generating and backing up the signing key, turning on two-factor authentication and setting `UPDATE_REPO`. Say that losing the key ends automatic updates for existing installs. after: Add a GitHub Actions release workflow
- Owner test, then stop.
  Done when one release updates the host and the clients on both OSes, and *Connect* needs no extra click whether the client, the host or both were out of date, including with nobody signed in to the host. Tests prove both programs reject a bad signature, a bad hash and an older version, and a broken release rolls back on each side.

## M6: Smoothness

Measure before and after each change.

- Add the statistics overlay and its hotkey.
  FPS, bitrate, round-trip time, loss, encode time, decode time, estimated total latency, decoder in use, and direct or relayed from `tailscale status --json` when available. Show a small notice when relayed.
- Add D3D11VA decoding on Windows and VA-API on Ubuntu, falling back to software automatically if either fails. NVIDIA on Ubuntu may lack VA-API. after: Add the statistics overlay
- Adapt the bitrate between 2 and 40 Mbps using loss and rising round-trip time, dropping quickly and recovering slowly. after: Add the statistics overlay
  Reserve bandwidth for sound first. On a slow relayed connection, lower quality automatically and tell the user why.
- Reconnect automatically after an unexpected disconnect: keep the last frame dimmed and retry for 30 seconds.
- Add forward error correction only if measurements show it helps. `[design]` after: Adapt the bitrate
- Owner test, then stop.
  Targets: no more than about 40 ms added on top of network round-trip time at 1080p60. Video and sound stay usable at 2% packet loss and recover within 1 second after a brief dropout. The owner also checks real GPU encoding, latency feel, keyboard grab on each desktop, direct and relayed Tailscale, restart, lock, sign-in and UAC.
