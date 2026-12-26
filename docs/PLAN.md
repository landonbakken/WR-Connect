# Build plan: personal remote desktop (host + client)

Name: **WR-Connect**. Keep the name in one constant.

## Owner's setup

- **Host:** a Windows desktop with a hardware H.264 encoder and one 1080p monitor.
- **Clients:** a Windows 11 laptop, and a computer on the latest Ubuntu release, which has Wayland only.
- **Code signing:** none. The owner will not pay for a certificate.

## 1. Goal

Two small programs that let the owner control one main Windows PC from their other computers, with low-latency video, keyboard and mouse, sound, a strong immersive mode, and clipboard sync.

- **Host:** runs on one Windows 10/11 PC. Captures, encodes, sends video and sound, and replays input. Installed as a Windows service with full rights, which the owner has approved.
- **Client:** runs on Windows 10/11 and Ubuntu. Decodes, displays, and captures input. A Mac client is wanted later (see below).
- **Network:** nearly always Tailscale, often over the internet. There is no server other than the host.

Simplicity is a requirement. The owner rejected existing tools for being too complicated. When a choice is unclear, pick the option with fewer settings and less code.

### Must have

- H.264 video at 1080p60, hardware encoded
- Keyboard and mouse only
- Host sound played on the client
- **Full access after a restart, at the login and lock screens, and at UAC prompts, with nobody at the host**
- Immersive mode with one toggle hotkey
- Clipboard sync in both directions: text, images and files
- Enter the host's key once on each client, then a one-click connect
- Required automatic updates for **both host and client**, from one shared GitHub release

### Later, not now

- Mac client. Do not build it yet, but avoid choices that would make it hard to add.

### Out of scope

Do not build these unless the owner asks:

- Multiple monitors (primary monitor only)
- Gamepads, touch, pen, microphone
- File transfer other than copy and paste
- Accounts, web interface, relay server, NAT traversal
- Linux host, more than one client at a time

## 2. Rules for the agent

1. Work through the stages in section 11 in order. Stop at the end of each one for a short owner try-out. Do not start the next until they confirm.
2. Do not copy code from Sunshine, Moonlight, Parsec or their forks. General-purpose libraries are fine.
3. Check current versions and docs for every crate and OS API before using them. This plan names libraries, not verified versions.
4. If a choice here proves wrong, explain why and propose a replacement before changing it.
5. Never claim something was tested on hardware you cannot access. Say what was only compiled.
6. Never log keystrokes, clipboard contents, names of copied files, the host key, or private keys.
7. Prefer clear errors in plain English over silent retries.

## 3. Technology

| Area | Choice | Reason |
|---|---|---|
| Language | Rust, one Cargo workspace | One language for both OSes |
| Transport | QUIC via `quinn` | Encryption, any number of streams with priorities, and unreliable datagrams on one UDP port |
| Host capture | DXGI Desktop Duplication | Low latency, separate cursor shape data |
| Host encode | Media Foundation hardware H.264 | Works with NVIDIA, AMD and Intel |
| Host sound | WASAPI loopback, encoded with Opus | Captures what the PC is playing, with low delay |
| Client window, input and sound | SDL3 | Audio playback, fullscreen, keyboard grab and relative mouse on Windows and Wayland |
| Client menus and settings | `egui`, drawn inside the SDL3 window | One small Rust library that looks the same on every OS |
| Host installer | The host `.exe` installs itself and the keeper | No separate installer tool to learn or maintain |
| Update signing | Ed25519 in minisign format | Passphrase-protected keys with little custom code |
| Client decode | FFmpeg (LGPL build, dynamically linked) | Software and hardware decoding on both OSes |
| Host input | `SendInput` with scancodes | Standard Windows API |

Put the encoder and decoder behind traits. If Media Foundation latency is poor on the owner's GPU, a vendor encoder can then replace it without touching the rest.

```text
crates/
  protocol/   message types, shared version number, order and pace of video, host key check, shared tests
  sound/      Opus encoding and decoding, shared by host and client
  clipboard/  what is copied, what is sent, and pictures; also the Windows clipboard, shared by host and client
  net/        the QUIC connection, shared by host and client, tested on a simulated network
  update/     manifest, signature, version and state checks, shared by host and client
  keeper/     Windows only: the service that updates, starts and rolls back the host
  host/       Windows only: capture, encode, inject, audio, clipboard, tray, installer
  release/    owner's command that builds, signs and publishes a release
  client/     Windows + Ubuntu: decode, render, input, audio, clipboard, updater
```

### Host processes

An ordinary app cannot see or control UAC prompts, the lock screen, or the login screen. The host is therefore split into roles. The service role is its own small program, the **keeper**, so that a broken release cannot break its own updater. The other roles are one executable, the **host**, which every update replaces:

| Role | Runs as | Job |
|---|---|---|
| Service (keeper) | SYSTEM, starts at boot | Downloads through a low-privilege helper, verifies and installs host updates, starts the host, rolls back. Rarely changes. |
| Host main | SYSTEM, started by the keeper | Reports health to the keeper. Holds the host key and settings. Starts, watches and restarts the roles below, and passes everything between them. |
| Network | LocalService without privileges, low integrity, cannot start programs | QUIC, host key check, message parsing |
| Session agent | SYSTEM, in the active console session | Screen capture, encoding, cursor, keyboard and mouse |
| User helper (Stage 1) | The signed-in user | Sound and clipboard, later the tray icon |

- These are real, separate processes. For development, `wr-connect-host console` runs the same roles as the current user, on this PC only, without installing anything.
- Main is in the middle, and the others never talk to each other. Each link is two one-way pipes: inherited ones for the network process, and named ones for the session agent, because handles cannot be passed to another session. The names are random, only main's own account can open them, and each side checks the other's process ID.
- Main checks every message from the network process again, and accepts input only while a client is connected.
- The split keeps somebody who takes over the network process away from the files, the updater and the key file, but not from the desktop: that process can send input and receive the video, and that means control of the PC.
- Video moves one frame at a time. The agent captures only with main's permission, which comes back once the network process has sent the frame, so old video never queues up.
- Each role reports every second from the loop that does its work. Main restarts one that ends, breaks the rules or goes silent for 5 seconds, waiting a little longer each time. This never ends main: a missing network, monitor or client must not look like a bad release to the keeper.
- The user helper is absent before sign-in. Video and input must work without it.
- The session agent follows the active input desktop (normal, UAC, lock, login) and reattaches capture and input when it changes.
- When another session gets the monitor (sign-in, sign-out, user switch), main replaces the session agent and keeps the client connected.

## 4. Connection and security

- The host listens on one configurable UDP port. By default it binds **only to the Tailscale interface**, found with `tailscale ip -4` or by interface address. LAN access is an explicit setting.
- The host starts before anyone signs in, so Tailscale must too. Setup must tell the owner to turn on Tailscale's *Run unattended* option on the host and check that it is on.
- Consider the device key expiring in Tailscale. Tell the owner how to disable key expiry for the host, or it could drop off the network while they are away.
- If Tailscale is not running, the host waits and retries, and its tray icon says why.
- The client accepts an IP address or a Tailscale MagicDNS name.
- Reject all input, video and clipboard messages until the host key check passes.

**Host key**

1. On first run the host creates one long random key. It is stored under `ProgramData`, readable only by SYSTEM and administrators. It is never committed to GitHub, logged or included in a release.
2. The owner chooses *Show key* in the host tray, which needs administrator approval, and types or pastes the key into the client once. The client saves it in a file only that user can read.
3. On each connection, both sides prove they know the key without sending it: each sends an HMAC, labelled with its own side so it cannot be echoed back, made with the key over exported keying material from that TLS session. This also proves to the client that it reached the real host, so the host's self-signed certificate needs no separate check.
4. A wrong key gives a clear message, and repeated failures are slowed down.

The client opens one stream and sends its proof first. The host answers with a result and its own proof, which the client checks before it sends anything else. Until then the host allows no other stream or datagram, and closes the connection after 5 seconds.

There are no pairing codes, client certificates or list of paired computers. *Make new key* in the host tray, which also needs administrator approval, disconnects any client and shuts out every computer until the new key is entered on it.

Anyone with the key has complete control of the PC, including administrator actions.

**One client at a time:** a second client with the key is asked whether to take over. Taking over disconnects the first with a clear message.

## 5. Protocol

Start each connection with a handshake containing the app version. Use bounded lengths for every field and never panic on malformed data.

| Data | Transport | Notes |
|---|---|---|
| Control | Reliable stream | Handshake, settings, keyframe requests, stats |
| Input | Reliable stream, highest priority | Coalesce queued absolute mouse moves |
| Video | One reliable stream per frame | The oldest frame goes first. Captures are skipped, never queued |
| Sound | Datagrams | Small Opus packets with sequence numbers and timestamps |
| Cursor shape and state | Reliable stream | |
| Clipboard | Reliable stream, lowest priority | Must never delay input |

**Versions must match exactly.** The host and client share one version number and are always released together. Do not write any code to support older or newer versions, and do not add protocol ranges or capability flags. The version check comes right after the host key check, in a fixed format that never changes, so mismatched versions can still give a clear message:

- Client older than host: run the required update, then reconnect.
- Host older than client: the client asks the host to update, waits, then reconnects (section 10).

The version check and the "update now" request are the only messages allowed between mismatched versions. Accept them only after the host key check, whose format also never changes.

The fixed parts are written by hand and tested against literal bytes. Everything after them may change in each release and uses `serde` with `postcard`. Each message has a length that is checked against its stream's limit before any memory is allocated.

## 6. Video

**Host**

- Capture the primary monitor. Handle `DXGI_ERROR_ACCESS_LOST`, resolution changes, HDR being on, and display sleep by recreating capture.
- Convert BGRA to NV12 on the GPU (BT.709 limited range, signalled in the stream). Avoid copying frames to the CPU.
- Encode with low-latency mode, no B-frames, and no lookahead. Send keyframes on connect, on request, and after a resolution change.
- Send 1080p, which is the host monitor's size. Scale down if the desktop is ever larger, keeping its aspect ratio, and for a while on a slow network, as described below.
- Send nothing when the screen is unchanged, except a few extra frames after motion stops so text sharpens. Send a heartbeat so a still screen is not mistaken for a dead connection.

**Network**

- Tailscale normally uses a 1280-byte MTU. QUIC packets are at most 1232 bytes, so they never need IP fragmentation.
- Each frame has its own QUIC stream: a header with the frame ID, flags and capture time, then the frame. QUIC sends lost packets again, and the client puts the frames back in order.
- This was measured at 14 Mbps with 2% loss and 20 ms each way. Datagrams with a new keyframe after each loss showed about 1% of the frames. Streams showed all of them, with a median delay of 55 ms.
- Send a frame only when the network has room for it. QUIC does not slow down for losses, so this alone keeps old video from piling up. A capture is also skipped when nothing has arrived for 75 ms longer than usual.
- A heartbeat 10 times a second starts QUIC again soon after an outage: 1.2 s without a new picture after 1 s without a network, instead of 1.7 s.
- The client requests a keyframe only after a decoder error, or if it was too slow. Rate-limit these requests, and keep showing the last good picture until the keyframe arrives.
- The host's network process finds out how much the network carries. It starts at 5 Mbps and stays between 0.3 Mbps and the chosen quality's limit. If even the fastest packets are later than usual for 0.2 s, there is a queue: it drops to 85% of what arrives, and sends nothing until the queue is empty. Then it rises, slowly at first. What is usual is measured only with packets that find no queue of ours, so bad Wi-Fi, a longer route or lost packets do not lower the rate for long.
- Quality is only a limit on the bitrate: Low 8 Mbps, Balanced 20 Mbps, High 40 Mbps. The resolution follows by itself.
- Below about 4 Mbps, a picture that moves a lot is sent as 720p, coarse below about 2 Mbps, and below about 0.8 Mbps as coarse 540p. Large and ordinary text can then still be read, small text only with effort, and there are 10 to 20 pictures a second instead of 1 to 4. Small changes stay 1080p, and a full, sharp picture follows after a second or two without much movement.
- Reserve bandwidth for sound before setting the video bitrate.
- Add forward error correction in Stage 3, only if measurements show it helps.

**Client**

- Begin with software decoding, which also remains the fallback. A small C file in the client calls FFmpeg.
- On Windows the FFmpeg and SDL3 libraries sit beside the client's `.exe`. The client loads libraries only from its own folder and System32, and the host's programs only from System32.
- Then add D3D11VA on Windows and VA-API on Ubuntu. Fall back automatically if either fails. NVIDIA on Ubuntu may lack VA-API.
- Keep at most one decoded frame waiting. Always show the newest.
- Scale to fit with letterboxing, and map mouse positions correctly around the black bars.

The client prints basic statistics with `--stats`.

**Statistics overlay** (turned on from the session menu): FPS, bitrate, round-trip time, loss, encode time, decode time, estimated total latency, decoder in use, and whether Tailscale is *direct* or *relayed*. Get the last from `tailscale status --json` when available. If relayed, show a small notice, since that is a likely cause of lag.

### Sound

- The user helper captures the default output device with WASAPI loopback. Follow changes to the default device and format.
- Encode 48 kHz stereo Opus at about 128 kbps in 10 ms packets.
- The client uses a small adaptive buffer (about 30-60 ms) and Opus loss concealment. Correct clock drift gradually so delay never builds up.
- Loopback may deliver nothing during silence. Treat that as silence, not an error.
- Keep sound within about 80 ms of video, but never delay video to wait for it.
- Sound also keeps playing on the host's speakers. The volume keys change the client computer's own volume.
- When less than about 1 Mbps is left for video, sound drops to 48 kbps.
- No sound is expected before sign-in. It starts automatically afterwards without reconnecting.

## 7. Input and immersive mode

**Keyboard**

- Send physical key positions as USB HID usages (SDL scancodes) and map them to Windows scancodes on the host, including extended keys. The host's layout decides the character.
- Volume up, volume down and mute change only the client's volume, which is what the owner hears. Play/pause, stop, next and previous go to the host only in immersive mode.
- Test Right Ctrl, Right Alt/AltGr, Print Screen, Pause, numpad, arrow keys and media keys.

**Mouse**

- *Desktop mode* (default): send absolute positions. Draw the cursor locally using the host's cursor shape so it feels immediate. Do not also draw it in the video.
- *Game mode* (session menu): send relative motion with the pointer locked.
- Support left, right, middle, both side buttons, and vertical and horizontal scrolling with high-resolution deltas.
- Do not switch modes automatically when the host cursor hides, because many apps hide it while typing.

**Immersive mode**

| | On | Off |
|---|---|---|
| Window | Borderless fullscreen | Windowed or fullscreen |
| Alt+Tab, Win, Win+Shift+S, Alt+F4, Ctrl+Esc, Ctrl+Shift+Esc, etc. | Go to the host | Stay on the client |
| Other keys, when focused | Go to the host | Go to the host |
| Mouse | Confined to the window | Can leave |

- It is on by default when connecting. Remember the last choice.
- Show a small message for about 2 seconds on each change, including the hotkey to undo it.
- **Ctrl+Shift+I** toggles immersive mode. It is the program's only hotkey. Handle it locally and never send the I. Ctrl and Shift were already sent, so release them on the host when it fires.
- On Ubuntu, support Wayland. GNOME may ask permission to inhibit shortcuts. Detect refusal and explain it rather than failing silently.

**Session menu:** a small menu shown when immersive mode is off, for everything that has no hotkey: send Ctrl+Alt+Del, lock the host, desktop or game mouse, statistics, mute, and disconnect.

Ctrl+Alt+Del cannot be captured by the client, so the host service generates it with `SendSAS`. This needs the Windows policy that lets services simulate it, which the installer sets after telling the owner. Win+L may not be capturable on every client, hence the lock item in the menu. Ctrl+Shift+Esc should open Task Manager on the host.

**No stuck keys.** The host tracks everything held down and releases it all when the client loses focus, disconnects, toggles immersive mode, is replaced, or sends no heartbeat for 1 second. The client sends an explicit release-all on focus loss. Each heartbeat carries the full set of held keys, so one still held after a short dropout is pressed again. This needs automated tests.

## 8. Clipboard

- Sync Unicode text and images (sent as PNG) both ways, only while connected.
- Prevent echo loops using a content hash and origin marker.
- Connecting changes neither clipboard. `--view-only` leaves the client's alone.
- A copy that holds both text and an image is sent as text. One that holds files is not sent until files work.
- Limits: 1 MB of text, 20 MB and 67 megapixels per image. Check decoded image dimensions before allocating memory. Notify the user when something is too large.
- On Windows, respect clipboard markers that tell monitoring apps to ignore an item, as password managers use.
- On Wayland, clipboard access may require focus, so also sync when the client gains focus.
- Provide an on/off setting on the client.

### Files

- Files and folders work both ways, like text and images.
- If everything copied would take less than 1 second to send, send it at once to the other computer's temporary folder and put those real files on its clipboard. They then paste into any program, including chat apps that accept only real files on disk. Delete them after 7 days, unless they are still on the clipboard.
- For anything larger, copying sends only names and sizes. The contents are sent when the owner pastes, straight to where they paste. On Windows, offer these as virtual files, which Explorer copies with its own progress window. Programs that accept only real files cannot paste them.
- The receiving side asks for a file by its number in the current offer, never by a path. Unsafe names are refused.
- If a paste would take longer than 5 seconds, ask first, once, on the computer where the owner pastes. The time is the total size divided by the speed measured on this connection, because Tailscale and the internet are often slower than the Wi-Fi.
- Files have the lowest priority and are sent in small pieces, so input, sound and video stay good.

### Screenshots

- In immersive mode Win+Shift+S opens the host's Snipping Tool. Its picture is sent as lossless PNG, so it is sharper than a screenshot of the video.
- The client saves the PNG in its own temporary folder and puts both the picture and that file on its clipboard. A path on the host would not work on the client.

## 9. User interface

**Client:** one small window with the saved host, a *Connect* button, a place to enter the host key, and Settings. Settings contains only quality (Low / Balanced / High), volume, clipboard sync, start in immersive mode, and update status. On an unexpected disconnect, keep the last frame dimmed and retry until the owner cancels, since a host restart can take minutes.

**Host:** a simple installer and a tray icon. Menu: status, show key, make new key, open logs, stop service. The service always starts at boot. Show clearly when someone is connected.

While a client is connected, the host prevents sleep and display-off. Store client config as a readable file in the normal per-user folder, with private keys readable only by that user.

## 10. Automatic updates

One GitHub release contains the host and all clients, with the same version number. Publishing it is the only step the owner takes.

**Source:** the latest stable release of a public GitHub repository. The name is one constant shared by the host and client:

```rust
/// "owner/repo". Leave empty to disable updates.
pub const UPDATE_REPO: &str = "landonbakken/WR-Connect";
```

An empty value disables update checks without an error. No GitHub token may be included in either program.

**Release files**

- Windows x64 host installer, able to run silently
- Windows x64 client: portable `.exe` package with its libraries
- Ubuntu x64 client: a self-contained folder installed under the user's home
- `release-manifest.json`: version, and for each package the file name, size and SHA-256
- `release-manifest.json.sig`: Ed25519 signature of the manifest

Fetch the manifest from `https://github.com/OWNER/REPO/releases/latest/download/release-manifest.json`, which avoids needing the GitHub API. Download each package from the release of the exact version in the manifest (`releases/download/v<version>/<file>`), so files of two releases are never mixed.

**Rules for both**

- Verify the signature against two public keys compiled into the program (a main key and an offline backup), then check the size and SHA-256. Reject the update if anything fails, and explain why.
- Install only versions newer than the current one. Ignore drafts and prereleases.
- Never check, download or install during a session. On the host, a restart or 12 hours overrides this, so a faulty host cannot block its own fix.
- Keep the previous version and restore it if the new one does not start correctly.

**Client**

1. Check at launch and whenever *Connect* is pressed. If a newer version exists, install it **before connecting**. There is no skip option.
2. Show a simple progress screen, restart, then continue the connection automatically.
3. Install per user, without administrator or root rights.
4. If GitHub cannot be reached within 5 seconds, try to connect anyway. The exact version check still applies.

**Host**

The first release has only the keeper and a host that reports it is healthy, offers a small menu and contains the screen proof. Everything later arrives by update.

1. The keeper checks at service start, every 15 minutes while no client is connected, and immediately when a client with the host key asks. After a failed check it retries in 1 minute.
2. The keeper never touches the network as SYSTEM. It starts its own `.exe` in *fetch* mode as LocalService, which uses WinHTTP and only streams bytes back through a pipe. The keeper caps the size, writes to a folder only SYSTEM and administrators can write to, and does the signature and hash checks on that copy.
3. A client's request only means "check now". The client can never supply a file, URL or version.
4. Each version has its own folder. The keeper writes and flushes the new one, then replaces `state.json`, then stops the old host and starts the new one, normally within 60 seconds and with nobody signed in. If `state.json` is damaged, it scans the version folders and their recorded hashes. If the data folder cannot be trusted or moved aside, it uses the spare `C:\Program Files\WR-Connect\data\` until its next start.
5. The host must send `READY` within 2 minutes and then regular `ALIVE` messages. The keeper saves an attempt count before each start and clears it after 5 healthy minutes or a clean shutdown. After 3 failures it returns to the previous version, logs the reason, and accepts only something newer. If both versions fail, it alternates them slowly and keeps checking for updates. Report a rollback to the client.
6. If the keeper crashes, Windows service recovery restarts it, repeatedly if needed.

**Hard to change after the first install:** the service name `WR-Connect`; `C:\Program Files\WR-Connect\versions\<version>\` and the admin-only `C:\ProgramData\WR-Connect\`; the keeper-host messages (`READY`, `ALIVE`, `BUSY`, `CHECK`, `RETRY`, and `STOP` to the host) and start arguments; the manifest (`format`, `product`, `version`, named packages; ignore unknown fields, refuse an unknown `format`); the host package being one `.exe`; both public keys and the repo name, which are in the keeper, so an ordinary update does not change them. `CHECK` asks for an update check now, and `RETRY` also allows the version that was rolled back. A later host release can still replace the keeper, but build and test that before it is needed.

**When versions differ:** whichever side is older updates. If the client is newer, it shows "Updating the host", asks the host to update, and retries for up to 3 minutes. If the host failed or rolled back, show the reason and a *Try again* button that tells the host to retry that version.

**Releases:** the owner runs one release command on their laptop. It builds, runs the tests, signs the manifest, uploads to a draft, publishes in one step marked as latest, then downloads the result anonymously to check it. If anything fails, publish nothing. It refuses test keys. Ubuntu packages may later be built by GitHub Actions, but signing stays on the laptop.

The signing key stays on the owner's laptop, protected by a passphrase they type for each release, and never goes into the repo or GitHub. Because the host installs updates with SYSTEM rights, anyone with this key and access to the repo could control the host. The owner's instructions are in [HOST.md](HOST.md). The backup key is kept offline and is used only if the main one is lost. Losing both means existing installs cannot auto-update.

The update signing key is separate from the host key in section 4. The repository, including the source, became public with the first release. The releases are not signed with a Windows certificate, so tell the owner about SmartScreen warnings, and check whether Smart App Control is on for each PC because it can block unsigned programs.

## 11. Stages

On 2026-12-26 the owner judged the video good enough for now and replaced the earlier milestones M0 to M6 with these stages. The items are in [TODO.md](../TODO.md). Statistics and heavy tests wait.

**Built so far:** the keeper and updating host, and video, keyboard and mouse from a Windows client over Tailscale. The *M0 proof* in the code and in HOST.md is the test program for the UAC, lock and login screens. It passed for UAC and lock; the login screen after a restart is still to be tested.

| Stage | Contents | Done when |
|---|---|---|
| 1. Functionality | Sound, clipboard for text and images, immersive mode and basic hotkeys | The owner hears the host, copies and pastes both ways, and Alt+Tab and similar act on the host |
| 2. Advanced systems | File clipboard, full-quality screenshots | Files paste into a folder on the other computer, long transfers ask first, and a host screenshot pastes on the client |
| 3. Performance | Statistics, smoothness, hardware decoding | No more than about 40 ms added to the network round-trip time at 1080p60, usable at 2% packet loss, recovered within 1 second after a brief dropout |
| 4. Quality of life | Automatic client updates, client window and menus, host tray, Ubuntu client, full access after a restart, heavy tests | The full owner test in TODO.md passes |

Stages 1 to 3 are for the Windows client. Ubuntu follows in Stage 4.

Until the restart test and the full owner test pass, tell the owner not to rely on the program as their only way in.

## 12. Testing

**Automated**

- Protocol round trips, malformed messages, and fuzzing of all network parsers
- Video frames that arrive late, twice or out of order
- Key mapping and stuck-key release
- Mouse mapping with letterboxing and display scaling
- Host key check: right key, wrong key, and a replayed or relayed proof
- Clipboard loop prevention and size limits
- Every updater rejection case
- Version mismatch in both directions, and connecting when GitHub is unreachable
- Sound with lost, late and reordered packets, and clock drift
- Malformed messages between host roles, and restarting each role
- A simulated network with delay, jitter and loss

CI must build the host on Windows, build the client on Windows and Ubuntu, and run formatting, lints and tests. Until the repo is on GitHub, one local script runs the same checks.

**Manual, by the owner:** real GPU encoding, latency feel, keyboard grab on each desktop, and Tailscale direct and relayed connections, plus restart, lock, sign-in and UAC. Do the first restart test while physically near the host.

## 13. Known risks

- **Powered-off monitor:** Windows may have no display to capture. The owner may need to leave the monitor on or use an HDMI dummy plug.
- **Before Windows starts:** a BitLocker PIN, BIOS password or boot menu cannot be controlled by any Windows program. BitLocker without a PIN normally starts by itself, but can ask for a recovery key after firmware changes.
- **Host powered off or asleep:** the program cannot wake it. Suggest disabling sleep on AC power and enabling the BIOS option to power on after an outage.
- **Wi-Fi before sign-in:** the host's network must connect without a user signed in. Check this in the restart test. Ethernet is preferred.
- **Broken host:** recommend keeping another way to reach the PC until the restart test has passed and several real updates have succeeded.
- **Do not weaken Windows:** full rights are approved for the service, but do not disable UAC, the lock screen, Defender or the firewall, and do not store the Windows password. Add only the one firewall rule needed.
- **Anti-cheat:** some games ignore or flag simulated input. Do not attempt to bypass this.
- **Protected video:** some streaming services appear black. This is expected.
- **Relayed Tailscale:** speed may be too low for 1080p60. Lower quality automatically and tell the user why.

## 14. First task

1. Done: the plan was reviewed and the owner answered the open questions.
2. Done: the M0 proof is built. The owner runs it during the install visit.
3. Done: the updating host is installed, and remote control works. The restart test on the host is still to be done.
4. Build Stage 1, starting with sound.
