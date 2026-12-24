# TODO

WR-Connect, a personal remote desktop: a Windows host and a client for Windows and Ubuntu, over Tailscale. The full plan, including the owner's setup and decisions, is in [docs/PLAN.md](docs/PLAN.md); `§` numbers below point to its sections. Finished items are deleted from this file, so the plan is where the full spec stays.

**Status: the owner approved starting M0 on 2026-12-24.** Later sections still wait for the owner test before them.

**Tags:** `[design]` needs the owner's approval on a choice first. `[alone]` can't run beside other work. `after:` needs that item merged first. `(?)` is unclear; the text holds the best guess.

**Milestones are gates.** Sections run in order. Each ends with an owner test item. Stop there, hand over the manual test list, and do not start the next section until the owner confirms.

## Rules for every item

These are standing rules, not tasks.

- **Goal (§1):** let the owner control one main Windows PC from their other computers with low-latency video, keyboard, mouse, sound, a strong immersive mode and clipboard sync. There is no server other than the host.
- **Simplicity is a requirement (§1):** when a choice is unclear, pick the one with fewer settings and less code.
- **Must have (§1):** 1080p60 hardware-encoded H.264; keyboard and mouse only; host sound on the client; full access after a restart, at login and lock screens and at UAC prompts with nobody at the host; immersive mode with one toggle hotkey; two-way clipboard for text and images; entering the host's key once per client, then one-click connect; required automatic updates of host and client from one GitHub release.
- **Out of scope unless the owner asks (§1):** multiple monitors, gamepads, touch, pen, microphone, file transfer, accounts, web interface, relay server, NAT traversal, Linux host, more than one client at a time.
- **Later, not now (§1):** a Mac client. Do not build it yet, but avoid choices that would make it hard to add.
- Do not copy code from Sunshine, Moonlight, Parsec or their forks. General-purpose libraries are fine (§2).
- Check current versions and docs for every crate and OS API before using it. The plan names libraries, not verified versions (§2).
- If a choice in the plan proves wrong, explain why and propose a replacement before changing it (§2).
- Never claim something was tested on hardware you cannot access. Say what was only compiled (§2).
- Never log keystrokes, clipboard contents, the host key or private keys (§2).
- Prefer clear errors in plain English over silent retries (§2).
- Versions must match exactly. No code for older or newer versions, no protocol ranges, no capability flags (§5).
- Every network and pipe field has a bounded length, and malformed data never causes a panic (§5).
- Do not weaken Windows: never disable UAC, the lock screen, Defender or the firewall, and never store the Windows password. Add only the one firewall rule needed (§13).
- Do not try to bypass anti-cheat. Protected video showing black is expected (§13).
- The name is WR-Connect, kept in one constant.
- The host key and the update signing key are different things, and neither is ever committed.

## M0: UAC and login screen proof

- Install the build tools after the owner agrees: Rust and the MSVC build tools. Done when an empty project builds on Windows.
  Rust is not on the PATH of the owner's laptop. The host itself should only need finished programs copied to it.
- Prove that capture, hardware encoding and input work on the UAC and login screens of the host with a small test program. after: Install the build tools
  If hardware encoding fails there, use a software encoder on those screens only.
- Owner test, then stop: hand over exact steps to run the proof on the host.
  Done when the results are clear for both screens.

## M1: Video and basic input

- Set up building on Ubuntu, and install what SDL3 and FFmpeg need on both OSes, after the owner agrees. Done when an empty project builds on Ubuntu.
  Moved here from M0 by the owner. WSL on the laptop has no Linux distribution; the other choice is the owner's Ubuntu computer.
- Create the Cargo workspace with `crates/protocol`, `crates/host` (Windows only) and `crates/client`, one shared version number and one name constant. Done when all three build. `[alone]` after: Set up building on Ubuntu
- Define the message types and handshake in `crates/protocol`, with round-trip and malformed-message tests. `[design]` after: Create the Cargo workspace
  Control: reliable stream (handshake, settings, keyframe requests, stats). Input: reliable stream, highest priority, queued absolute mouse moves coalesced. Video and sound: datagrams. Cursor shape and state: reliable stream. Clipboard: reliable stream, lowest priority, never delays input. The version check comes right after the host key check, in a fixed format that never changes.
- Add video packetizing to `crates/protocol`, with tests for lost, duplicated and reordered packets. after: Define the message types
  Header: frame ID, packet index, packet count, flags, capture timestamp. Read the maximum datagram size from QUIC at runtime (Tailscale normally has a 1280-byte MTU) and never rely on IP fragmentation. Drop late frames, never queue them. Discard incomplete frames once newer ones arrive, then send a rate-limited keyframe request.
- Add fuzz targets for every network parser in `crates/protocol`. Done when a short fuzz run finds no panic. after: Add video packetizing
- Add a CI workflow: host on Windows, client on Windows and Ubuntu, with formatting, lints and tests, plus one local script that runs the same checks. after: Create the Cargo workspace
  There is no GitHub remote yet, so only the local script runs for now.
- Write the host process design for the four roles and their named pipes, for M1 to follow even while it runs from an elevated console. `[design]` after: Create the Cargo workspace
  Service: SYSTEM, starts at boot, manages the other roles and installs updates, no network code. Network: low-privilege service account, QUIC, host key check, parsing. Session agent: SYSTEM in the active console session, capture, encoding, input. User helper: signed-in user, tray, clipboard, sound; video and input must work without it.
- Add the QUIC connection with `quinn` between host and client. after: Define the message types
  Make sure congestion control does not build up a queue of old video.
- Add the host key check, with tests for the right key, a wrong key, and a replayed or relayed proof. after: Add the QUIC connection
  The host creates one long random key on first run. Each side sends an HMAC, labelled with its own side, made with the key over exported keying material from the TLS session, so the key itself is never sent. Its format never changes, because it runs before the version check. Reject all input, video and clipboard messages until it passes. A wrong key gives a clear message, and repeated failures are slowed down. Until the tray exists, both sides read the key from a file outside the repo.
- Bind the host to one configurable UDP port on the Tailscale interface only, found with `tailscale ip -4` or by interface address, with LAN access as an explicit setting. after: Add the QUIC connection
  If Tailscale is not running, wait, retry and report why. The client accepts an IP address or a MagicDNS name.
- Capture the primary monitor in `crates/host` with DXGI Desktop Duplication. Done when capture recovers by itself from each interruption below. after: Create the Cargo workspace
  Recreate capture on `DXGI_ERROR_ACCESS_LOST`, resolution changes, HDR being on and display sleep. Get the cursor shape separately from the image.
- Convert BGRA to NV12 on the GPU (BT.709 limited range, signalled in the stream) at 1080p, without copying frames to the CPU. Scale down only if the desktop is larger, keeping its aspect ratio. after: Capture the primary monitor
- Encode H.264 with Media Foundation hardware encoding behind an encoder trait, so a vendor encoder can replace it. Done when it sustains 1080p60. after: Convert BGRA to NV12
  Low-latency mode, no B-frames, no lookahead. Keyframes on connect, on request and after a resolution change. Start at 15 Mbps.
- Write basic statistics to the log: FPS, bitrate, round-trip time, loss, encode and decode time, and estimated latency. Done when growing delay would be visible. after: Show video in an SDL3 window
- Stop sending video when the screen is unchanged, apart from a few extra frames after motion so text sharpens, and send a heartbeat so a still screen is not seen as a dead connection. after: Encode H.264
- Decode H.264 in the client with FFmpeg software decoding (LGPL build, dynamically linked) behind a decoder trait. It stays as the permanent fallback. after: Add video packetizing
- Show video in an SDL3 window, scaled to fit with letterboxing, with at most one decoded frame waiting and always the newest shown. after: Decode H.264
- Send keys as USB HID usages (SDL scancodes) and inject them on the host with `SendInput` scancodes, including extended keys. The host's layout decides the character. after: Add the QUIC connection
  Automated tests cover the key mapping. Check Right Ctrl, Right Alt/AltGr, Print Screen, Pause, numpad, arrow keys and media keys.
- Send absolute mouse positions, buttons and scrolling, with tests for letterboxing and display scaling. after: Show video in an SDL3 window
  Left, right, middle and both side buttons, plus vertical and horizontal scrolling with high-resolution deltas.
- Draw the cursor on the client using the host's cursor shape, and do not also draw it in the video. after: Send absolute mouse positions
- Release every held key and button on the host when the client loses focus, disconnects or sends no heartbeat for 1 second, with automated tests. after: Send keys as USB HID usages
  The client also sends an explicit release-all on focus loss. Each heartbeat carries the full set of held keys, so one still held after a short dropout is pressed again. M2 adds the immersive toggle and takeover cases.
- Add a simulated network with delay, jitter and loss to the automated tests. after: Add video packetizing
- Owner test, then stop: hand over exact build, run and test instructions.
  Done when the owner can use the host from Windows and Ubuntu clients over Tailscale for 15 minutes with no crash, growing delay or stuck keys.

## M2: Client window and immersive mode

- Store the host key under `ProgramData`, readable only by SYSTEM, administrators and the network role, and the client's saved copy in a file only that user can read.
- Add the host tray icon with status, show key, make new key, open logs and stop service. after: Store the host key
  Showing or replacing the key needs administrator approval. A new key disconnects any client and shuts out every computer until it is entered there. Show clearly when someone is connected. Say why when Tailscale is not running.
- Ask a second client with the key whether to take over, and disconnect the first with a clear message. Held keys are released on takeover.
- Build the client window with `egui` inside the SDL3 window: saved host, *Connect*, a place to enter the host key once, and Settings. `[design]` after: Store the host key
  Settings has only quality, volume, clipboard sync, start in immersive mode and update status. Quality changes only the bitrate limit, always at 1080p: Low 8 Mbps, Balanced 20 Mbps, High 40 Mbps. Store config as a readable file in the normal per-user folder.
- Add immersive mode to the client, on by default when connecting and remembering the last choice. Done when Ctrl+Shift+I toggles it and it matches the table in §7.
  Ctrl+Shift+I is the only hotkey. Handle it locally, never send the I, and release Ctrl and Shift on the host.
  On: borderless fullscreen, mouse confined, and Alt+Tab, Win, Alt+F4, Ctrl+Esc, Ctrl+Shift+Esc and similar go to the host. Off: windowed or fullscreen, those shortcuts stay on the client and the mouse can leave. Other keys go to the host when focused in both. Show a message for about 2 seconds on each change with the hotkey to undo it. Toggling releases all held keys.
- Support shortcut grabbing on Ubuntu Wayland, and explain it to the user when GNOME refuses to inhibit shortcuts. after: Add immersive mode
- Add game mouse mode: relative motion with the pointer locked, switched only from the session menu and never automatically when the host cursor hides.
- Add a small session menu, shown when immersive mode is off: send Ctrl+Alt+Del, lock the host, desktop or game mouse, statistics, mute, and disconnect. `[design]` after: Add immersive mode
  Statistics, mute, and Ctrl+Alt+Del and lock get their real behavior in M6, M4 and M3. Leave each out until it works.
- Reconnect automatically after an unexpected disconnect: keep the last frame dimmed and retry until the owner cancels. Done when it survives a host restart.
- Check that Ctrl+Shift+Esc opens Task Manager on the host. after: Add immersive mode
- Keep the host awake, with its display on, while a client is connected.
- Owner test, then stop.
  Done when system shortcuts reach the host on Windows and Ubuntu, Ctrl+Shift+I always releases control, clients without the right key are rejected, and pulling the network cable while holding a key leaves nothing stuck.

## M3: Service, restart, lock screen and UAC

- Give the owner a short summary of the security design before writing the full service. `[design]`
- Build the Windows service and split the host into its four roles, talking over named pipes restricted to the expected accounts. `[alone]` after: Give the owner a short summary
  Validate every message, since the network role handles untrusted data. Tests cover malformed messages between roles and restarting each role.
- Follow the active input desktop (normal, UAC, lock, login) in the session agent, reattaching capture and input when it changes. after: Build the Windows service
- Follow sign-in, sign-out, lock and user switching in the service, and move the session agent to the active console session. after: Build the Windows service
- Restart any role that dies, including the service itself. Done when killing any of them recovers within 10 seconds. after: Build the Windows service
- Send Ctrl+Alt+Del with `SendSAS` and add locking the host, both from the session menu. after: Build the Windows service
  The installer sets the Windows policy that lets services simulate Ctrl+Alt+Del, after telling the owner.
- Build a simple host installer and uninstaller into the host `.exe` itself, able to run silently and adding only the one firewall rule. after: Build the Windows service
  The service always starts at boot. Setup tells the owner to turn on Tailscale's *Run unattended* option and checks that it is on. It also explains how to disable Tailscale key expiry for the host.
- Write the owner's host setup guide covering the known risks in §13. after: Build a simple host installer
  Powered-off monitor (leave it on or use an HDMI dummy plug). BitLocker PIN, BIOS password and boot menu cannot be controlled; BitLocker may ask for a recovery key after firmware changes. The program cannot wake a sleeping or powered-off host: disable sleep on AC power and enable power-on after an outage in the BIOS. Check that the network connects before sign-in; Ethernet is preferred. Keep another way in until M5 has passed and several real updates have succeeded.
- Owner test, then stop. Do the first restart test while physically near the host.
  Done when, with nobody touching the host: the owner restarts it from the client, reconnects at the login screen and signs in; locks and unlocks it; approves a UAC prompt and controls an administrator app without the session dropping; Ctrl+Alt+Del works; killing any role recovers within 10 seconds; and reinstalling through a remote session comes back by itself. Until this passes, tell the owner not to rely on this as their only way in.

## M4: Sound and clipboard

- Capture the host's default output device with WASAPI loopback in the user helper and encode it as Opus. Done when it follows changes of default device and format.
  48 kHz stereo, about 128 kbps, 10 ms packets with sequence numbers and timestamps. No data during silence counts as silence, not an error. Sound keeps playing on the host's speakers. Before sign-in no sound is expected; afterwards it starts without reconnecting.
- Play sound on the client with a 30-60 ms adaptive buffer and Opus loss concealment. Tests cover lost, late and reordered packets and clock drift. after: Capture the host's default output device
  Correct drift gradually so delay never grows. Stay within about 80 ms of video, but never delay video for sound.
- Add the client's own mute and volume, including mute in the session menu. after: Play sound on the client
- Sync clipboard text both ways while connected, Unicode up to 1 MB, using a content hash and origin marker to prevent loops. Tests cover loops and limits.
  Respect the Windows markers that tell monitoring apps to ignore an item. On Wayland, also sync when the client gains focus. Notify the user when something is too large. The client has an on/off setting.
- Sync clipboard images both ways as PNG, up to 20 MB each, checking decoded dimensions before allocating memory. Done when a large transfer causes no input lag. after: Sync clipboard text
- Owner test, then stop.
  Done when sound plays cleanly for 30 minutes on both client OSes with no growing delay, survives changing the output device and starts after a remote sign-in; and text (including emoji and multiple lines) and images copy both ways with no loops or input lag.

## M5: Automatic updates and releases

- Add the shared `UPDATE_REPO` constant ("owner/repo"), where an empty value disables update checks without an error. No GitHub token may be in either program.
- Write the shared updater checks: fetch the manifest, then verify its Ed25519 signature against two compiled-in public keys (main and offline backup), then the file size and SHA-256. Tests cover every rejection case. `[design]` after: Add the shared `UPDATE_REPO`
  Manifest URL: `https://github.com/OWNER/REPO/releases/latest/download/release-manifest.json`. It lists the version, and each package's file name, size and SHA-256; the signature is `release-manifest.json.sig`. Install only newer versions. Ignore drafts and prereleases. Never check, download or install during a session. Explain why an update was rejected.
- Package the Windows x64 host installer, the portable Windows x64 client with its libraries, and the Ubuntu x64 client as a self-contained folder in the user's home.
- Update the client before connecting, at launch and on *Connect*, with no skip option. Done when it restarts and continues the connection by itself. after: Write the shared updater checks
  Show a simple progress screen. Install per user without administrator or root rights. If GitHub cannot be reached within 5 seconds, try to connect anyway; the exact version check still applies.
- Update the host at service start, every 15 minutes while no client is connected, and when a client with the host key asks. after: Write the shared updater checks
  The network role downloads. The service copies the files to a folder only SYSTEM and administrators can write to, then does its own checks on that copy. A client request only means "check now" and can never supply a file, URL or version. Install silently with nobody signed in and accept connections again, normally within 60 seconds.
- Keep the previous version on both sides and restore it if the new one does not start correctly. Done when a deliberately broken build rolls back on each side. after: Update the host
  The host logs the reason, does not retry that version automatically and reports it to the client.
- Handle version mismatches, with tests in both directions and with GitHub unreachable. after: Update the client
  Older client: update, then reconnect. Older host: show "Updating the host", ask it to update, and retry for up to 3 minutes. If the host failed or rolled back, show the reason and a *Try again* button. Only the version check and "update now" are allowed between mismatched versions, and only after the host key check.
- Add a GitHub Actions release workflow on version tags that builds everything, runs tests, signs the manifest, uploads to a draft and publishes in one step. If any build fails, publish nothing. after: Package the Windows x64 host
  Keep the signing key in Actions secrets, never in the repo. Run the signing job only for tags pushed by the owner, never for pull requests. Pin third-party actions to exact commits. The repo, including its source, becomes public at this point.
- Write short owner instructions for generating and backing up the signing key, turning on two-factor authentication and setting `UPDATE_REPO`. Say that the backup key stays offline, and that losing both keys ends automatic updates for existing installs. Cover SmartScreen warnings, since releases have no Windows certificate, and checking whether Smart App Control is on. after: Add a GitHub Actions release workflow
- Owner test, then stop.
  Done when one release updates the host and the clients on both OSes, and *Connect* needs no extra click whether the client, the host or both were out of date, including with nobody signed in to the host. Tests prove both programs reject a bad signature, a bad hash and an older version, and a broken release rolls back on each side.

## M6: Smoothness

Measure before and after each change.

- Add the statistics overlay, turned on from the session menu.
  FPS, bitrate, round-trip time, loss, encode time, decode time, estimated total latency, decoder in use, and direct or relayed from `tailscale status --json` when available. Show a small notice when relayed.
- Add D3D11VA decoding on Windows and VA-API on Ubuntu, falling back to software automatically if either fails. NVIDIA on Ubuntu may lack VA-API. after: Add the statistics overlay
- Adapt the bitrate between 2 Mbps and the chosen quality's limit using loss and rising round-trip time, dropping quickly and recovering slowly. after: Add the statistics overlay
  Reserve bandwidth for sound first. On a slow relayed connection, lower quality automatically and tell the user why.
- Add forward error correction only if measurements show it helps. `[design]` after: Adapt the bitrate
- Owner test, then stop.
  Targets: no more than about 40 ms added on top of network round-trip time at 1080p60. Video and sound stay usable at 2% packet loss and recover within 1 second after a brief dropout. The owner also checks real GPU encoding, latency feel, keyboard grab on each desktop, direct and relayed Tailscale, restart, lock, sign-in and UAC.
