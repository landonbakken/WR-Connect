# Build plan: personal remote desktop (host + client)

Name: **WR-Connect**, kept in one constant. Open work is in [TODO.md](../TODO.md).

## Owner's setup

- **Host:** a Windows desktop with a hardware H.264 encoder and one 1080p monitor.
- **Clients:** a Windows 11 laptop, and a computer on the latest Ubuntu release (Wayland only).
- **Code signing:** none. The owner will not pay for a certificate.

## 1. Goal

Two small programs that let the owner control one main Windows PC from their other computers: low-latency video, keyboard, mouse, sound, a strong immersive mode and clipboard sync.

- **Host:** one Windows 10/11 PC. Installed as a service with full rights (owner approved).
- **Client:** Windows 10/11 and Ubuntu.
- **Network:** nearly always Tailscale, often over the internet. No server other than the host.

**Simplicity is a requirement.** The owner rejected existing tools as too complicated. When a choice is unclear, pick fewer settings and less code.

**Must have:** hardware-encoded H.264 at 1080p60; keyboard and mouse only; host sound on the client; full access after a restart, at login and lock screens and at UAC prompts with nobody at the host; immersive mode with one toggle hotkey; two-way clipboard (text, images, files); host key entered once per client, then one-click connect; required automatic updates of host and client from one GitHub release.

**Later:** a Mac client. Do not build it, but do not make it hard to add.

**Out of scope unless the owner asks:** multiple monitors, gamepads, touch, pen, microphone, file transfer other than copy and paste, accounts, web interface, relay server, NAT traversal, Linux host, more than one client at a time.

**Dropped:** forward error correction.

**Postponed until the owner asks:** asking a second client whether to take over, the host tray icon, fuzz tests.

## 2. Rules for the agent

1. Follow the stages in §11; after each, wait for the owner to confirm a try-out.
2. Copy no code from Sunshine, Moonlight, Parsec or forks. General libraries are fine.
3. Check current docs for crates and OS APIs before use.
4. Before changing a choice here, explain why and propose a replacement.
5. Never claim a test on hardware you cannot access; say what was only compiled.
6. Never log keystrokes, clipboard contents, copied file names, host or private keys.
7. Clear plain-English errors over silent retries.
8. Fewer, larger releases, and early try-outs on the real computers.

## 3. Technology

Rust workspace. QUIC (`quinn`) on one UDP port. Host: DXGI Desktop Duplication, Media Foundation hardware H.264 (behind a trait), WASAPI loopback, Opus, `SendInput` scancodes. Client: SDL3, `egui` inside its window, FFmpeg (LGPL, dynamic). Updates: Ed25519 (minisign). Crates: `protocol`, `sound`, `clipboard`, `net`, `update`, `keeper`, `host`, `release`, `client`.

### Host processes

Reaching UAC, lock and login screens needs separate processes:

- **Keeper** (service, SYSTEM): updates, starts and rolls back the host. A separate program, so a bad release cannot break the updater.
- **Host main** (SYSTEM): holds key and settings, watches the other roles, passes everything between them.
- **Network** (LocalService, no privileges, low integrity, cannot start programs): QUIC, key check, parsing. Taking it over reaches no files or key, but does give control of the PC.
- **Session agent** (SYSTEM, console session): capture, encoding, cursor, input; follows the normal, UAC, lock and login desktops.
- **User helper** (signed-in user): sound and clipboard. Video and input work without it.

Roles talk only to main, over private pipes with process IDs checked. Main validates all network messages and accepts input only while a client is connected. It restarts dead or silent (5 s) roles with growing delays and never exits over them. `wr-connect-host console` runs them locally as the current user, without installing.

## 4. Connection and security

- Listen **only on the Tailscale interface** by default, on a configurable port; LAN is an explicit setting. Wait and retry without Tailscale. The client takes an IP or MagicDNS name.
- Setup makes sure Tailscale's *Run unattended* is on and explains disabling key expiry for the host.
- **Host key:** one long random key under `ProgramData`, readable only by SYSTEM and administrators, never in GitHub, logs or releases. Showing it needs administrator approval (`show-key`). Typed once per client, saved readable only by that user.
- Both sides prove it with a side-labelled HMAC over exported TLS keying material, never sending it. This also authenticates the host. Slow repeated failures.
- The client proves first. Until then: one stream, nothing else, closed after 5 seconds. No input, video or clipboard before the check.
- No pairing codes or client certificates. *Make new key* (tray, later; administrator approval) disconnects and shuts out all clients. The key gives complete control of the PC.
- **One client at a time.** A second is refused unless it passes `--take-over`, which disconnects the first with a message.

## 5. Protocol

- Every field has a bounded length, checked before allocating. Malformed data never panics.
- One reliable stream per video frame; skip captures rather than queue. Sound is datagrams. Input has top priority, clipboard lowest.
- **Versions must match exactly:** no code for other versions, protocol ranges or capability flags.
- Key check, then version check; both formats never change. Mismatched versions may exchange only the version check and "update now" (§10).

## 6. Video

Built: 1080p primary monitor, low-latency H.264 without B-frames, nothing sent while unchanged, software decoding, newest frame shown.

- Quality limits bitrate only: Low 8, Balanced 20, High 40 Mbps. The host adapts rate and resolution to the link.
- Hardware decoding: D3D11VA (Windows), VA-API (Ubuntu; NVIDIA may lack it), falling back to software.
- Statistics overlay: FPS, bitrate, round-trip time, loss, encode, decode and estimated total latency, decoder, *direct* or *relayed* (`tailscale status --json`). Notice when relayed.
- The client loads libraries only from its own folder and System32; the host only from System32.

### Sound

Built: Opus, about 30-60 ms client buffer. Keep within about 80 ms of video; never delay video for it.

## 7. Input and immersive mode

- Keys are sent as physical positions; the host layout picks characters. Volume and mute change only the client. Play/pause, stop, next and previous reach the host only when immersive.
- **Mouse:** desktop mode (default) sends absolute positions and draws the host cursor locally. Game mode (session menu only, never automatic) sends relative motion with a locked pointer.
- **Immersive mode:** borderless fullscreen, mouse confined, system shortcuts (Alt+Tab, Win, Alt+F4, Ctrl+Shift+Esc etc.) go to the host. Off: they stay on the client. On by default; remember the choice; show a short message on change.
- **Ctrl+Shift+I** toggles it. The only other hotkey is **Ctrl+Shift+M** for the session menu. Ubuntu: Wayland; explain a refused shortcut inhibit.
- **Session menu** (title bar or Ctrl+Shift+M, also in immersive mode): Ctrl+Alt+Del, lock host, desktop/game mouse, statistics, mute, disconnect. The service sends Ctrl+Alt+Del with `SendSAS`; the installer sets the needed Windows policy after telling the owner.
- **No stuck keys:** release all on focus loss, disconnect, toggle, takeover or 1 s without heartbeat. Heartbeats carry held keys, which are pressed again. Tested automatically.

## 8. Clipboard

- Unicode text and images (as PNG), both ways, only while connected. Echo loops are blocked by hash and origin.
- Connecting changes neither clipboard. `--view-only` leaves the client's alone. Text wins over an image in one copy.
- Limits: 1 MB text; 20 MB and 67 megapixels per image, checked before allocating. Say when too large.
- Respect Windows markers that hide items from monitoring apps (password managers). Client on/off setting.
- On Wayland also sync when the client gains focus.

### Files

- Files and folders, both ways.
- If the whole copy would send in under 1 second, send it at once to the other side's temporary folder (readable only by that user) and put those real files on its clipboard, so they paste anywhere. Delete after 7 days, unless still on the clipboard.
- Otherwise copying sends only names and sizes, and contents go when pasted, straight to the destination. On Windows use virtual files (Explorer's progress window); programs that need real files cannot paste these.
- Files are requested by number in the current offer, never by path. Refuse unsafe names.
- Over 5 seconds (total size / speed measured on this connection), ask once before sending, where the owner pastes.
- Lowest priority, small pieces.

### Screenshots

In immersive mode Win+Shift+S opens the host's Snipping Tool. Its picture is sent as lossless PNG. The client saves it in its temporary folder and puts both picture and file on its clipboard (a host path would not work).

## 9. User interface

**Client:** one small window: saved host, *Connect*, key entry, Settings (only quality, volume, clipboard sync, start immersive, update status). Readable per-user config. After an unexpected disconnect, dim the last frame and retry until cancelled.

**Host:** installer, later a tray icon (status and why, show key, make new key, open logs, stop service; show when someone is connected). Service starts at boot. No sleep or display-off while a client is connected.

## 10. Automatic updates

One GitHub release holds host and clients under one version. Source: latest stable release of the public `UPDATE_REPO = "landonbakken/WR-Connect"` (empty disables). No GitHub token in any program.

**Files:** Windows x64 host installer (can run silently), Windows x64 client (portable, with libraries), Ubuntu x64 client (folder in the user's home), `release-manifest.json` (version; package names, sizes, SHA-256) and `.sig`. Manifest from `releases/latest/download/`, packages from `releases/download/v<version>/`.

**Both:** verify the signature against two built-in public keys (main, offline backup), then size and hash. Only newer versions, no drafts or prereleases. Nothing during a session (on the host, a restart or 12 hours overrides). Keep the previous version and restore it if the new one fails to start.

**Client:** check at launch and on *Connect*; install **before connecting**, no skip; show progress, restart, continue. Per user, no admin rights. If GitHub does not answer in 5 s, connect anyway.

**Host** (built except where TODO.md says):

- The keeper checks at start, every minute while no client is connected, and when a client with the key asks. That request only means "check now", never a file, URL or version.
- It never uses the network as SYSTEM: a LocalService fetch process streams bytes to it; it verifies its own admin-only copy.
- `READY` within 2 minutes, then `ALIVE`. After 3 failed starts, roll back, accept only newer, and report it to the client.

**Hard to change after install:** service name `WR-Connect`; `C:\Program Files\WR-Connect\versions\<version>\`; `C:\ProgramData\WR-Connect\`; messages `READY`, `ALIVE`, `BUSY`, `CHECK`, `RETRY` (also allows the rolled-back version), `STOP` and start arguments; manifest fields `format`, `product`, `version`, packages (ignore unknown fields, refuse unknown `format`); one-`.exe` host package; keys and repo name, which are in the keeper; the keeper's log lines about checks and the name `wr-connect-host.exe.new`, which the host reads (`crates/update/src/status.rs`); the installed client's files and start words (`crates/update/src/client.rs`); the version check in `crates/protocol/src/handshake.rs`, where an unknown status means "keep waiting and show the text". Until a host update can replace the keeper, keeper changes need the installer run on the host.

**Version mismatch:** the older side updates. A newer client shows "Updating the host", asks for it and retries up to 3 minutes. If the host failed or rolled back, show why and *Try again*.

**Releases:** one command on the laptop builds, tests, signs, uploads a draft, publishes, then downloads to check. Any failure publishes nothing; test keys are refused. Ubuntu may be built by GitHub Actions. The passphrase-protected signing key stays off GitHub; with repo access it controls the host. It is not the host key. See [HOST.md](HOST.md). No Windows certificate: warn about SmartScreen and check Smart App Control.

## 11. Stages

| Stage | Contents | Done when |
|---|---|---|
| 1. Functionality | Sound, text and image clipboard, immersive mode, basic hotkeys (built; try-out pending) | Owner hears the host, copies and pastes both ways, Alt+Tab etc. act on the host |
| 2. Advanced systems | File clipboard, full-quality screenshots | Files paste into a folder on the other side, long transfers ask first, a host screenshot pastes on the client |
| 3. Performance | Statistics, smoothness, hardware decoding | At most about 40 ms added to network round-trip at 1080p60, usable at 2% loss, recovered within 1 s of a dropout |
| 4. Quality of life | Client updates, window and menus, Ubuntu client, full access after restart, heavy tests (tray postponed) | The full owner test in TODO.md passes |

Stages 1 to 3 are for the Windows client. Until the restart test and full owner test pass, tell the owner not to rely on WR-Connect as the only way in.

## 12. Testing

- **Few and small** tests, on the risky parts: parsing, key check, stuck keys, mouse mapping, clipboard limits, updater rejections, version mismatch.
- The GitHub install test runs by itself only for installer, keeper and updater changes. Other tests run on the laptop when publishing.
- **Owner, by hand:** GPU encoding, latency feel, keyboard grab, direct and relayed Tailscale, restart, lock, sign-in, UAC. First restart test near the host.

## 13. Known risks

- **Powered-off monitor** may leave nothing to capture: leave it on or use an HDMI dummy plug.
- **Before Windows starts** (BitLocker PIN or recovery, BIOS password, boot menu) nothing can be controlled.
- **Host off or asleep** cannot be woken: no sleep on AC, BIOS power-on after outages.
- **Network before sign-in** must work; Ethernet preferred.
- **Broken host:** keep another way in until the restart test and several real updates succeed.
- **Do not weaken Windows:** never disable UAC, lock screen, Defender or firewall, or store the Windows password. Add only one firewall rule.
- **Anti-cheat:** do not bypass. Protected video shows black.
- **Relayed Tailscale** may be too slow for 1080p60.

## 14. First task

Done. Remote control works; continue with §11. Still owed: the test of the login screen after a host restart (the *M0 proof* in the code and HOST.md; UAC and lock screens passed).
