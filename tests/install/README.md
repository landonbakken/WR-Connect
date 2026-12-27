# Install test

Tests the real installer, the keeper service, updates and rollbacks on throwaway Windows PCs that GitHub provides for one job each. Never on a real PC: the scripts that change anything load `guard.ps1` first, which refuses anywhere else.

## Running it

On GitHub: **Actions > Host install test > Run workflow**. It also runs on every push to `main` that touches the installer, the keeper or the updater, then without `Self-test` and `real-times`. It uses no secrets, and the test keys in `crates/release/tests/keys`, which real releases refuse.

On any PC, without installing anything:

```powershell
tests\install\check.ps1                                         # mistakes in the scripts
tests\install\build.ps1 -Work target\install-test -FastOnly     # programs with test keys
tests\install\selftest.ps1 -Work target\install-test            # server, updates, rollbacks, kills
```

## How it works

1. `build.ps1` copies the repo to a throwaway folder and edits the copy: test keys, `https://localhost:47443` in place of GitHub, version numbers and shorter times. The real source has no switches for any of this.
2. `server.ps1` answers like GitHub, redirects included, and can misbehave. `machine.ps1` makes the throwaway PC trust its certificate.
3. Faulty hosts are played by `tools/src/bin/stand-in.rs`. The good 0.1.0 and 0.1.1 are the real host.
4. Each set below runs on its own PC, at the same time as the others.

| Set | What it covers |
|---|---|
| `install` | Silent install, service settings, permissions, a normal user's attempts, the download helper's rights, updates, deleting old versions, the host key's file, a key planted before the install, the firewall rule, uninstall, reinstall, the real roles (rights, killed, hung, stopped, updated, without Tailscale, and a client that connects on that PC), and the same rights with roles played by a stand-in |
| `refusals` | Wrong key, changed manifest, wrong size or hash, older version, untrusted certificate, redirect to HTTP, broken and stalled downloads, server down |
| `rollbacks` | Crash, never ready, hang, a child left behind, two bad releases in a row, then a good one |
| `kills` | Keeper killed at eight moments; `state.json` damaged, deleted or locked; programs quarantined |
| `repairs` | Stopping during a download, a host that ignores the stop, installing over a running, damaged or crash-looping one, an install that cannot finish |
| `folders` | Folders owned by a user, held open or replaced by a link; the event log |
| `proof` | Install, status, report and remove of the screen proof, with and without WR-Connect |
| `real-times` | One rollback and one update with the shipped times |

## When something fails

The job's summary lists every check. Each failed one saves the log, `state.json`, service settings, events, processes and permissions in `evidence` in the job's `logs-` artifact. If `Self-test` passes and a set fails, look at the installer, the service or that PC first, not at the scripts.

## What this cannot show

- A restart, and updates before anyone signs in
- Windows 11 Home: the runner is Windows Server 2025
- Smart App Control and SmartScreen
- Wi-Fi that connects late, sleep and Fast Startup
- Downloads from the real GitHub
- Video, keyboard and mouse, and a connection from another PC or through Tailscale
- What the proof finds on the UAC, lock and login screens
