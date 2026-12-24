# Build plan: personal remote desktop (host + client)

Working name: `remotedesk`. Keep the name in one constant so it is easy to change.

## 1. Goal

Two small programs that let the owner control one main Windows PC from their other computers, with low-latency video, keyboard and mouse, sound, a strong immersive mode, and clipboard sync.

- **Host:** runs on one Windows 10/11 PC. Captures, encodes, sends video and sound, and replays input. Installed as a Windows service with full rights, which the owner has approved.
- **Client:** runs on Windows 10/11, Ubuntu, and Mac. Decodes, displays, and captures input.
- **Network:** nearly always Tailscale, often over the internet. There is no server other than the host.

Simplicity is a requirement. The owner rejected existing tools for being too complicated. When a choice is unclear, pick the option with fewer settings and less code.

### Must have

- H.264 video at 1080p60, hardware encoded
- Keyboard and mouse only
- Host sound played on the client
- **Full access after a restart, at the login and lock screens, and at UAC prompts, with nobody at the host**
- Immersive mode with one toggle hotkey
- Clipboard sync in both directions, text and images
- One-time pairing, then a one-click connect
- Required automatic updates for **both host and client**, from one shared GitHub release

### Out of scope

Do not build these unless the owner asks:

- Multiple monitors (primary monitor only)
- Gamepads, touch, pen, microphone
- File transfer
- Accounts, web interface, relay server, NAT traversal
- Mac support, Linux host, more than one client at a time

## 2. Rules for the agent

1. Work through the milestones in order. Stop at the end of each one and give the owner the manual test list. Do not start the next until they confirm.
2. Do not copy code from Sunshine, Moonlight, Parsec or their forks. General-purpose libraries are fine.
3. Check current versions and docs for every crate and OS API before using them. This plan names libraries, not verified versions.
4. If a choice here proves wrong, explain why and propose a replacement before changing it.
5. Never claim something was tested on hardware you cannot access. Say what was only compiled.
6. Never log keystrokes, clipboard contents, pairing codes, or private keys.
7. Prefer clear errors in plain English over silent retries.

## 3. Technology

| Area | Choice | Reason |
|---|---|---|
| Language | Rust, one Cargo workspace | One language for both OSes |
| Transport | QUIC via `quinn` | Encryption, reliable streams, and unreliable datagrams on one UDP port |
| Host capture | DXGI Desktop Duplication | Low latency, separate cursor shape data |
| Host encode | Media Foundation hardware H.264 | Works with NVIDIA, AMD and Intel |
| Host sound | WASAPI loopback, encoded with Opus | Captures what the PC is playing, with low delay |
| Client window, input and sound | SDL3 | Audio playback, fullscreen, keyboard grab and relative mouse on Windows, X11 and Wayland |
| Client decode | FFmpeg (LGPL build, dynamically linked) | Software and hardware decoding on both OSes |
| Host input | `SendInput` with scancodes | Standard Windows API |

Put the encoder and decoder behind traits. If Media Foundation latency is poor on the owner's GPU, a vendor encoder can then replace it without touching the rest.

```text
crates/
  protocol/   message types, shared version number, packetizing, pairing, shared tests
  host/       Windows only: service, capture, encode, inject, audio, clipboard, tray
  client/     Windows + Ubuntu: decode, render, input, audio, clipboard, updater
```

### Host processes

An ordinary app cannot see or control UAC prompts, the lock screen, or the login screen. The host is therefore one executable that runs in four roles:

| Role | Runs as | Job |
|---|---|---|
| Service | SYSTEM, starts at boot | Starts, watches and restarts the other roles. Verifies and installs host updates. No network code. |
| Network | Low-privilege service account | QUIC, authentication, pairing, message parsing |
| Session agent | SYSTEM, in the active console session | Screen capture, encoding, keyboard and mouse |
| User helper | The signed-in user | Tray icon, clipboard, sound |

- Roles communicate over named pipes restricted to the expected accounts. Validate every message, since the network role handles untrusted data.
- The user helper is absent before sign-in. Video and input must work without it.
- The session agent follows the active input desktop (normal, UAC, lock, login) and reattaches capture and input when it changes.
- The service follows sign-in, sign-out, lock and user-switch events and moves the session agent to the active console session.
- Design for these roles from M1, even though M1 may run them from an elevated console.

## 4. Connection and security

- The host listens on one configurable UDP port. By default it binds **only to the Tailscale interface**, found with `tailscale ip -4` or by interface address. LAN access is an explicit setting.
- The host starts before anyone signs in, so Tailscale must too. Setup must tell the owner to turn on Tailscale's *Run unattended* option on the host and check that it is on.
- Consider the device key expiring in Tailscale. Tell the owner how to disable key expiry for the host, or it could drop off the network while they are away.
- If Tailscale is not running, the host waits and retries, and its tray icon says why.
- The client accepts an IP address or a Tailscale MagicDNS name.
- Each side generates a persistent key and self-signed certificate on first run. After pairing, both sides pin the other's certificate (mutual TLS). Unknown clients can only attempt pairing.
- Reject all input, video and clipboard messages until authentication completes.

**Pairing**

1. The owner chooses *Pair new computer* in the host tray. It shows an 8-character code.
2. The owner enters the code on the client.
3. Run a password-authenticated key exchange (SPAKE2), bound to the TLS session using exported keying material. Do not send the code or a plain hash of it.
4. Codes expire after 2 minutes, one successful use, or 3 failures.

The host tray lists paired clients and can remove each one. Removing a connected client disconnects it immediately.

A paired client has complete control of the PC, including administrator actions. Starting a pairing must therefore require administrator approval on the host. Store host keys and pairings under `ProgramData`, readable only by SYSTEM, administrators and the network role as needed.

**One client at a time:** a second paired client is asked whether to take over. Taking over disconnects the first with a clear message.

## 5. Protocol

Start each connection with a handshake containing the app version. Use bounded lengths for every field and never panic on malformed data.

| Data | Transport | Notes |
|---|---|---|
| Control | Reliable stream | Handshake, settings, keyframe requests, stats |
| Input | Reliable stream, highest priority | Coalesce queued absolute mouse moves |
| Video | Datagrams | Late frames are dropped, never queued |
| Sound | Datagrams | Small Opus packets with sequence numbers and timestamps |
| Cursor shape and state | Reliable stream | |
| Clipboard | Reliable stream, lowest priority | Must never delay input |

**Versions must match exactly.** The host and client share one version number and are always released together. Do not write any code to support older or newer versions, and do not add protocol ranges or capability flags. The version check comes first, in a fixed format that never changes, so mismatched versions can still give a clear message:

- Client older than host: run the required update, then reconnect.
- Host older than client: the client asks the host to update, waits, then reconnects (section 10).

The version check and the "update now" request are the only messages allowed between mismatched versions. Accept them only from paired clients, after certificate checks.

## 6. Video

**Host**

- Capture the primary monitor. Handle `DXGI_ERROR_ACCESS_LOST`, resolution changes, HDR being on, and display sleep by recreating capture.
- Convert BGRA to NV12 on the GPU (BT.709 limited range, signalled in the stream). Avoid copying frames to the CPU.
- Encode with low-latency mode, no B-frames, and no lookahead. Send keyframes on connect, on request, and after a resolution change.
- Stay at the native aspect ratio and scale down to at most 1080p by default.
- Send nothing when the screen is unchanged, except a few extra frames after motion stops so text sharpens. Send a heartbeat so a still screen is not mistaken for a dead connection.

**Network**

- Tailscale normally uses a 1280-byte MTU. Read the maximum datagram size from QUIC at runtime and never rely on IP fragmentation.
- Packet header: frame ID, packet index, packet count, flags, capture timestamp.
- Discard incomplete frames once newer frames arrive, then request a keyframe. Rate-limit these requests.
- Start at 15 Mbps and adapt between 2 and 40 Mbps using loss and rising round-trip time. Drop quickly and recover slowly. Make sure QUIC congestion control does not build up a queue of old video.
- Reserve bandwidth for sound before setting the video bitrate.
- Add forward error correction in milestone 6, only if measurements show it helps.

**Client**

- Begin with software decoding, which also remains the fallback.
- Then add D3D11VA on Windows and VA-API on Ubuntu. Fall back automatically if either fails. NVIDIA on Ubuntu may lack VA-API.
- Keep at most one decoded frame waiting. Always show the newest.
- Scale to fit with letterboxing, and map mouse positions correctly around the black bars.

**Statistics overlay** (hotkey): FPS, bitrate, round-trip time, loss, encode time, decode time, estimated total latency, decoder in use, and whether Tailscale is *direct* or *relayed*. Get the last from `tailscale status --json` when available. If relayed, show a small notice, since that is a likely cause of lag.

### Sound

- The user helper captures the default output device with WASAPI loopback. Follow changes to the default device and format.
- Encode 48 kHz stereo Opus at about 128 kbps in 10 ms packets.
- The client uses a small adaptive buffer (about 30-60 ms) and Opus loss concealment. Correct clock drift gradually so delay never builds up.
- Loopback may deliver nothing during silence. Treat that as silence, not an error.
- Keep sound within about 80 ms of video, but never delay video to wait for it.
- Sound also keeps playing on the host's speakers. The client has its own mute and volume.
- No sound is expected before sign-in. It starts automatically afterwards without reconnecting.

## 7. Input and immersive mode

**Keyboard**

- Send physical key positions as USB HID usages (SDL scancodes) and map them to Windows scancodes on the host, including extended keys. The host's layout decides the character.
- Test Right Ctrl, Right Alt/AltGr, Print Screen, Pause, numpad, arrow keys and media keys.

**Mouse**

- *Desktop mode* (default): send absolute positions. Draw the cursor locally using the host's cursor shape so it feels immediate. Do not also draw it in the video.
- *Game mode* (hotkey): send relative motion with the pointer locked.
- Support left, right, middle, both side buttons, and vertical and horizontal scrolling with high-resolution deltas.
- Do not switch modes automatically when the host cursor hides, because many apps hide it while typing.

**Immersive mode**

| | On | Off |
|---|---|---|
| Window | Borderless fullscreen | Windowed or fullscreen |
| Alt+Tab, Win, Alt+F4, Ctrl+Esc, etc. | Go to the host | Stay on the client |
| Other keys, when focused | Go to the host | Go to the host |
| Mouse | Confined to the window | Can leave |

- It is on by default when connecting. Remember the last choice.
- Show a small message for about 2 seconds on each change, including the hotkey to undo it.
- Handle hotkeys locally and never send the final key. The modifiers were already sent, so release them on the host when a hotkey fires.
- On Ubuntu, support X11 and Wayland. GNOME on Wayland may ask permission to inhibit shortcuts. Detect refusal and explain it rather than failing silently.

| Default hotkey | Action |
|---|---|
| Ctrl+Alt+Shift+I | Toggle immersive mode |
| Ctrl+Alt+Shift+M | Toggle desktop/game mouse |
| Ctrl+Alt+Shift+S | Toggle statistics |
| Ctrl+Alt+Shift+A | Mute or unmute sound |
| Ctrl+Alt+Shift+Del | Send Ctrl+Alt+Del to the host |
| Ctrl+Alt+Shift+L | Lock the host |
| Ctrl+Alt+Shift+Q | Disconnect |

Ctrl+Alt+Del cannot be captured by the client, so the host service generates it with `SendSAS`. This needs the Windows policy that lets services simulate it, which the installer sets after telling the owner. Win+L may not be capturable on every client, hence the lock hotkey. Ctrl+Shift+Esc should open Task Manager on the host.

**No stuck keys.** The host tracks everything held down and releases it all when the client loses focus, disconnects, toggles immersive mode, is replaced, or sends no heartbeat for 1 second. The client sends an explicit release-all on focus loss. This needs automated tests.

## 8. Clipboard

- Sync Unicode text and images (sent as PNG) both ways, only while connected.
- Prevent echo loops using a content hash and origin marker.
- Limits: 1 MB of text, 20 MB per image. Check decoded image dimensions before allocating memory. Notify the user when something is too large.
- On Windows, respect clipboard markers that tell monitoring apps to ignore an item, as password managers use.
- On Wayland, clipboard access may require focus, so also sync when the client gains focus.
- Provide an on/off setting on the client.

## 9. User interface

**Client:** one small window with the saved host, a *Connect* button, a *Pair* button, and Settings. Settings contains only quality (Low / Balanced / High), volume, clipboard sync, start in immersive mode, and update status. On an unexpected disconnect, keep the last frame dimmed and retry for 30 seconds.

**Host:** a simple installer and a tray icon. Menu: status, pair new computer, paired computers, open logs, stop service. The service always starts at boot. Show clearly when someone is connected.

While a client is connected, the host prevents sleep and display-off. Store client config as a readable file in the normal per-user folder, with private keys readable only by that user.

## 10. Automatic updates

One GitHub release contains the host and all clients, with the same version number. Publishing it is the only step the owner takes.

**Source:** the latest stable release of a public GitHub repository. The owner will supply the name later, so use one constant shared by the host and client:

```rust
/// "owner/repo". Leave empty to disable updates.
pub const UPDATE_REPO: &str = "";
```

An empty value disables update checks without an error. No GitHub token may be included in either program.

**Release files**

- Windows x64 host installer, able to run silently
- Windows x64 client: portable `.exe` package with its libraries
- Ubuntu x64 client: AppImage, or a self-contained folder installed under the user's home
- `release-manifest.json`: version, and for each package the file name, size and SHA-256
- `release-manifest.json.sig`: Ed25519 signature of the manifest

Fetch the manifest from `https://github.com/OWNER/REPO/releases/latest/download/release-manifest.json`, which avoids needing the GitHub API.

**Rules for both**

- Verify the signature against a public key compiled into the program, then check the size and SHA-256. Reject the update if anything fails, and explain why.
- Install only versions newer than the current one. Ignore drafts and prereleases.
- Never check, download or install during a session.
- Keep the previous version and restore it if the new one does not start correctly.

**Client**

1. Check at launch and whenever *Connect* is pressed. If a newer version exists, install it **before connecting**. There is no skip option.
2. Show a simple progress screen, restart, then continue the connection automatically.
3. Install per user, without administrator or root rights.
4. If GitHub cannot be reached within 5 seconds, try to connect anyway. The exact version check still applies.

**Host**

1. Check at service start, every 15 minutes while no client is connected, and immediately when a paired client asks.
2. The network role downloads the files. The service copies them to a folder only SYSTEM and administrators can write to, then does the signature and hash checks itself on that copy. It must not trust the network role's result.
3. A client's request only means "check now". The client can never supply a file, URL or version.
4. Install silently with nobody signed in, restart all roles, and accept connections again, normally within 60 seconds.
5. If the new version does not start correctly, restore the old one, log the reason, and do not retry that version automatically. Report this to the client.

**When versions differ:** whichever side is older updates. If the client is newer, it shows "Updating the host", asks the host to update, and retries for up to 3 minutes. If the host failed or rolled back, show the reason and a *Try again* button that tells the host to retry that version.

**Releases:** add a GitHub Actions workflow that runs on version tags, builds the host and both clients, runs tests, and creates and signs the manifest. Upload everything to a draft, then publish it in one step so no one sees a partial release. If any build fails, publish nothing.

Keep the signing key in GitHub Actions secrets, never in the repo. Because the host installs updates with SYSTEM rights, anyone with this key and access to the repo could control the host. Limit the signing job to tags pushed by the owner, never run it for pull requests, and pin third-party actions to exact commits. Give the owner short instructions for generating and backing up the key, turning on two-factor authentication, and setting `UPDATE_REPO`. Losing the key means existing installs cannot auto-update.

## 11. Milestones

### M1: Video and basic input

Workspace, protocol, QUIC connection, capture, encode, software decode, display, keyboard and absolute mouse. Use a manually configured test key instead of pairing, and allow connections only when a development flag is set.

**Done when:** the owner can use the host desktop from Windows and Ubuntu clients over Tailscale for 15 minutes with no crash, growing delay, or stuck keys.

### M2: Pairing and immersive mode

Real pairing and pinned certificates, removal of the test key, immersive mode, game mouse, all hotkeys, client window and host tray.

**Done when:** system shortcuts reach the host on Windows, Ubuntu X11 and Ubuntu Wayland. The hotkey always releases control. Unpaired clients are rejected. Pulling the network cable while holding a key leaves nothing stuck.

### M3: Service, restart, lock screen and UAC

First build a small proof that capture, hardware encoding and input all work on the UAC and login screens on the owner's PC. If hardware encoding fails there, use a software encoder on those screens only. Then build the full service, roles, installer and uninstaller. Give the owner a short summary of the security design before writing the full version.

**Done when**, with nobody touching the host:

- The owner restarts the host from the client, reconnects at the login screen, and signs in
- They lock and unlock it
- They approve a UAC prompt and control an app running as administrator, without the session dropping
- Ctrl+Alt+Del works
- Killing any host role recovers within 10 seconds
- Reinstalling the host through a remote session comes back by itself

Until this passes, tell the owner not to rely on the program as their only way in.

### M4: Sound and clipboard

**Done when:** sound plays cleanly for 30 minutes on both client OSes with no growing delay, survives changing the output device, and starts after a remote sign-in. Text (including emoji and multiple lines) and images copy both ways, with no loops and no input lag during a large image transfer.

### M5: Automatic updates and releases

Packaging, signing, GitHub workflow, updater and rollback.

**Done when:** publishing one release updates the host and clients on both OSes. Pressing *Connect* works without another click whether the client, the host, or both were out of date, including with nobody signed in to the host. Tests prove both programs reject a bad signature, bad hash, and older version. A deliberately broken release rolls back on each side.

### M6: Smoothness

Hardware decoding, adaptive bitrate, statistics overlay, automatic reconnecting, and error correction if justified. Measure before and after each change.

**Targets:** no more than about 40 ms added on top of network round-trip time at 1080p60. Video and sound stay usable at 2% packet loss and recover within 1 second after a brief dropout.

## 12. Testing

**Automated**

- Protocol round trips, malformed messages, and fuzzing of all network parsers
- Packetizing with lost, duplicated and reordered packets
- Key mapping and stuck-key release
- Mouse mapping with letterboxing and display scaling
- Pairing expiry, wrong codes and reuse
- Clipboard loop prevention and size limits
- Every updater rejection case
- Version mismatch in both directions, and connecting when GitHub is unreachable
- Sound with lost, late and reordered packets, and clock drift
- Malformed messages between host roles, and restarting each role
- A simulated network with delay, jitter and loss

CI must build the host on Windows, build the client on Windows and Ubuntu, and run formatting, lints and tests.

**Manual, by the owner:** real GPU encoding, latency feel, keyboard grab on each desktop, and Tailscale direct and relayed connections, plus restart, lock, sign-in and UAC. Do the first restart test while physically near the host.

## 13. Known risks

- **Powered-off monitor:** Windows may have no display to capture. The owner may need to leave the monitor on or use an HDMI dummy plug.
- **Before Windows starts:** a BitLocker PIN, BIOS password or boot menu cannot be controlled by any Windows program. BitLocker without a PIN normally starts by itself, but can ask for a recovery key after firmware changes.
- **Host powered off or asleep:** the program cannot wake it. Suggest disabling sleep on AC power and enabling the BIOS option to power on after an outage.
- **Wi-Fi before sign-in:** the host's network must connect without a user signed in. Ethernet is preferred.
- **Broken host:** recommend keeping another way to reach the PC until M5 has passed and several real updates have succeeded.
- **Do not weaken Windows:** full rights are approved for the service, but do not disable UAC, the lock screen, Defender or the firewall, and do not store the Windows password. Add only the one firewall rule needed.
- **Anti-cheat:** some games ignore or flag simulated input. Do not attempt to bypass this.
- **Protected video:** some streaming services appear black. This is expected.
- **Relayed Tailscale:** speed may be too low for 1080p60. Lower quality automatically and tell the user why.

## 14. First task

1. Read this whole plan and list any conflicts or outdated assumptions.
2. Ask the owner for the host's GPU and the Ubuntu version in use, whether the host uses a BitLocker PIN, and whether it is on Ethernet.
3. Create the workspace, the protocol crate with tests, and CI.
4. Build M1, then stop with exact build, run and test instructions.
