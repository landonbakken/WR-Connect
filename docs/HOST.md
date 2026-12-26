# Owner's guide: keys, releases and the host PC

Commands are for PowerShell. "Laptop" is where you build and sign. "Host" is the PC that is hard to visit.

**The one thing to remember:** whoever has a signing key, its passphrase and your GitHub account can run anything on the host with full rights. Any one of these alone is not enough. A virus on the laptop could get all three, so keep the laptop clean and locked.

1. [Before anything](#1-before-anything)
2. [Make the signing keys](#2-make-the-signing-keys)
3. [First releases](#3-first-releases)
4. [The visit](#4-the-visit)
5. [After the visit](#5-after-the-visit)
6. [What would still need a visit](#6-what-would-still-need-a-visit)

## 1. Before anything

1. **Two-factor authentication.** On GitHub: your picture > **Settings** > **Password and authentication** > **Enable two-factor authentication**. Use an authenticator app, a passkey or a security key. Save the recovery codes somewhere other than the laptop. Do the same for the email account that can reset your GitHub password.
2. **Immutable releases: turn this on** before the first release. In the repo: **Settings** > **Releases** > **Enable release immutability**. Nobody can then swap a published file or move its tag. It covers only releases published after you turn it on. The release command works with it, because it uploads to a draft first.
3. **Keep the repo's name, your GitHub user name and the repo's public visibility.** The installed service looks only at `github.com/landonbakken/WR-Connect`. GitHub forwards a renamed repo only until somebody uses the old name. Nobody can install anything that way without your key, but updates would stop.
4. **Smart App Control on the host.** Look in **Windows Security** > **App & browser control** > **Smart App Control settings**.
   - **Off**, or not there: go on.
   - **On** or **Evaluation**: stop. It can block these unsigned programs, now or later. Do not turn it off for this. Decide what to do before you plan the visit.
5. **Keep your other remote access to the host.** WR-Connect's remote control is new, and it always needs a fallback.

## 2. Make the signing keys

Do this once, on the laptop. You need an empty USB stick, Git, Rust and the GitHub CLI. Sign in to the last one with `gh auth login`.

1. Pick two passphrases, one per key. A normal password of **at least 8 characters** works, but use ones that you use nowhere else. Longer is safer: if a key file is stolen, a short one can be guessed.
2. Save both in a password manager, or on paper kept away from the USB stick. Nobody can recover a forgotten passphrase.
3. Plug in the USB stick. Open **PowerShell from the Start menu**, not a terminal inside another app, so that no other program sees what you type.
4. Go to the repo folder and run:

   ```powershell
   cargo run -p wr-connect-release -- keys
   ```

5. Type the main passphrase twice. Nothing shows while you type. Then give the folder for the backup key, such as `E:\`, and type the backup passphrase twice.
   - Main key: `%USERPROFILE%\WR-Connect-signing\main.key`
   - Backup key: `backup.key` on the stick
   - A note that the stick "cannot limit who reads the file" is normal.
6. Open `crates/update/src/keys.rs`. Put in the two **public** keys that the command printed, in place of the empty `main` and `backup`. They start with `RW` and are safe to publish.
7. Commit and push:

   ```powershell
   git diff
   git add crates/update/src/keys.rs
   git commit -m "Add the public signing keys"
   git push
   ```

   `git diff` must show only those two lines.
8. **Test the backup key**, with the stick still in:

   ```powershell
   cargo run -p wr-connect-release -- publish --key E:\backup.key
   ```

   When it says `The key and passphrase are right`, press **Ctrl+C**. Nothing was published.
9. Take the stick out. Keep it offline, away from the laptop.

Never put a `.key` file in the repo, in cloud storage or in a message.

### If a key is lost or stolen

The installed service holds its own copy of both public keys. **An ordinary update does not change them.** New keys reach the host only when you run a newer installer there. A way to do that by update is planned but not built.

| What happened | What to do |
|---|---|
| Main key or its passphrase lost | Sign with the backup: `publish --key E:\backup.key`. Updates go on. You now have no spare, so replace both keys at the next chance. |
| Backup lost | Updates go on. Replace both keys at the next chance. |
| Both lost | No update can ever be installed. Make new keys and install by hand. |
| Laptop or a key stolen | 1. From another device, change your GitHub password. 2. Sign out the other sessions, and revoke **GitHub CLI** and any tokens in GitHub's settings. 3. Look for releases and commits that are not yours. 4. Replace both keys soon, because the host accepts the stolen one until then. |
| Key stolen **and** GitHub used by somebody else | Stop the service at once through your other remote access, in an administrator PowerShell: `Set-Service WR-Connect -StartupType Disabled; Stop-Service WR-Connect`. If a release you did not make was already installed, treat the host as taken over and reinstall Windows. |

**To replace both keys:** rename the `WR-Connect-signing` folder, do section 2 again with a new stick, raise the version and publish. The host will refuse that release, which is expected. Install that newest release on the host yourself, as in section 4, steps 1 to 4. That puts in the new keys and turns the service on again.

## 3. First releases

Everything must be committed on `main` and pushed.

**Before each release,** make sure every commit is yours. Somebody in your GitHub account could add one, and you would sign it. `check` and `publish` list the commits since the last release, before they ask for a passphrase. If one is not yours, press **Ctrl+C** and find out why. Anyone can put your name on a commit, so check what each one says too.

The first release has nothing to compare with, so look yourself:

```powershell
git log --format="%h %an: %s"
```

On GitHub, under **Actions**, the newest **Host install test** must be green.

### Publish 0.1.0

1. Try everything except signing and uploading:

   ```powershell
   cargo run -p wr-connect-release -- check
   ```

   It must end with `Everything a release needs is in order.`
2. Publish:

   ```powershell
   cargo run -p wr-connect-release -- publish
   ```

   It asks for the passphrase twice: near the start, then after the tests and builds to sign.
3. At **Your confirmation**, **write down the SHA-256 of the host program**, or take a photo. You need it at the visit. Then type `0.1.0`.
4. Wait for `WR-Connect 0.1.0 is published, and its public download is correct.`

### Publish 0.1.1

This is the update that the host will install by itself.

1. In the main `Cargo.toml`, change `version = "0.1.0"` to `version = "0.1.1"`.
2. Run `cargo check`. It updates `Cargo.lock`.
3. Commit both and push:

   ```powershell
   git add Cargo.toml Cargo.lock
   git commit -m "Version 0.1.1"
   git push
   ```

4. Run `publish` again, as above.
5. You can check the newest release at any time. This changes nothing:

   ```powershell
   cargo run -p wr-connect-release -- verify
   ```

### What the messages mean

| Message | Meaning |
|---|---|
| `Nothing was published.` | Safe. Fix the reason given and look at the version rule below. |
| `... public signing key is missing from this build.` | Section 2, steps 6 and 7, is not done. |
| `main here and main on GitHub differ.` | Push. If GitHub has commits you did not make, stop and find out why. |
| `IS PUBLISHED, but its public download is not checked yet.` | GitHub was slow. Run `verify` later. |
| `was public for a moment and has been taken back.` | The download was wrong. Use a new version number. |
| `could not be taken back`, `NOT KNOWN` or `IS WRONG` | Do what it says at once. It prints the exact command. |

**Version rule:** once the step `Tagging the source` has started, never use that number again, unless the message says `You can try again with the same version`. Go to the next number and leave the old tag alone. If it stopped before that step, the same number is fine.

Raise versions in small steps. The host never goes back to a lower number, so a typing mistake such as 100.0.0 stays. Make releases only with this command, never on the GitHub website.

## 4. The visit

Plan **about an hour**. Print this section or have it on your phone, with the **SHA-256 of 0.1.0**.

**Stop and leave the PC as it was** if Smart App Control is On or in Evaluation, if the SHA-256 differs, or if your other remote access does not work.

### Install

- [ ] **1. Download 0.1.0.** On the host, open `github.com/landonbakken/WR-Connect/releases/tag/v0.1.0` and download **`wr-connect-host.exe`**. Take it only from the Releases page. Files under *Actions* are test programs that trust a public key. If the browser warns that the file is not commonly downloaded, choose **Keep**.
- [ ] **2. Check that it is genuine.** In PowerShell:

  ```powershell
  (Get-FileHash "$env:USERPROFILE\Downloads\wr-connect-host.exe").Hash.ToLower()
  ```

  It must equal the SHA-256 you wrote down on the laptop. Do not compare with a number from the website: whoever changed the file could change that too.
- [ ] **3. Start it.** Double-click it. At **Windows protected your PC**, choose **More info** > **Run anyway**. That is expected, because it has no paid certificate.
- [ ] **4. Install.** Type `1` and Enter, then **Yes** for administrator rights. A new window opens. It must end with `WR-Connect 0.1.0 is installed, and its service is running.` This takes up to two minutes.

### Watch it update

- [ ] **5. Status.** In the same window, type `2`. It must say `The service is installed and running.`
- [ ] **6. Wait for 0.1.1.** The first check starts within seconds, and the download is only a few MB, so expect it **within about two minutes**. Repeat Status until it shows `"current": "0.1.1"`.
- [ ] **7. Wait 5 more minutes,** until Status shows `"proven": "0.1.1"`. Both versions stay in the list, so that it can go back.

"This program: WR-Connect host 0.1.0" does not change. That is the file you downloaded.

### Run the proof (about 15 minutes)

- [ ] **8. Start it.** Close anything private and turn the monitor on. Type `3`. **Take a photo of the steps it shows**, because signing out closes the window. Then type `y`.
- [ ] **9. Do the steps in your photo.** They are the same as in [proof/README.md](../proof/README.md), which has more help. Skip its steps for copying and for the terminal. The menu does those.
- [ ] **10. At the restart:** sign out first, then choose **Restart** on the login screen, not Shut down. When the login screen is back, press Space once, then touch nothing for **3 minutes** (the photo says 2; the extra one gives slow Wi-Fi time). **Note the time when you sign in.**

### Check that it updates before sign-in

- [ ] **11. Read the log.** Right-click Start > **Terminal (Admin)**:

  ```powershell
  Get-Content "C:\ProgramData\WR-Connect\logs\keeper.log" -Tail 30
  ```

  After the last `keeper 0.1.0 started`, look for these, **with a time before you signed in**:

  ```text
  Version 0.1.1 is ready.
  No update to install. Version 0.1.1 is not newer than the installed version 0.1.1.
  ```

  An `update check failed` line first is fine if the second line still came before sign-in. The keeper is the service itself. It stays at 0.1.0, because updates replace only the host program.

### Finish

- [ ] **12. Get the results.** Start `wr-connect-host.exe` again and type `4`. Read the `RESULT` line, then type `y` to copy `report.txt` and `log.txt` to the desktop. Take both with you. To see the pictures too, use step 9 of [proof/README.md](../proof/README.md).
- [ ] **13. Remove the proof.** Type `5`. It keeps its pictures, which can show private things. When you have what you need, delete the folder `C:\ProgramData\WR-Connect Proof`.
- [ ] **14. PC settings.**
  - Settings > System > Power: never sleep when plugged in.
  - BIOS: turn on again after a power cut. It is often called *Restore on AC power loss*.
  - Network: use a cable if you can. Wi-Fi must connect before anyone signs in, which step 11 shows.
- [ ] **15. Final Status.** `The service is installed and running.` and `"current": "0.1.1"`. Test your other remote access once more before you leave.

### If something goes wrong

| What you see | What to do |
|---|---|
| Windows blocks the program with no **Run anyway** | Stop. Smart App Control or antivirus did it. Do not turn them off. Note the message. |
| A question about Smart App Control, `Install anyway?` | Type `n`. Stop. |
| `was installed, but its service is NOT running` | Wait a minute and check Status. Then install once more. If it still fails, copy the log, uninstall and stop. |
| `is still running. Close other WR-Connect windows` | Close them, or restart the PC, then install again. |
| Still on 0.1.0 after 5 minutes | Read the log as in step 11. The next rows explain it. |
| `The update server could not be reached` | Check the internet connection. It tries again every minute. |
| `could not prove who it is` | Set the PC's clock. If that is right, a network filter or antivirus is reading secure traffic. |
| `answered with error 404` | The release is missing or not public. Run `verify` on the laptop. |
| `not signed with either of this program's signing keys` | Stop and uninstall. The keys in 0.1.0 are not the ones you sign with. |
| `Version 0.1.1 failed: ...` | It returns to 0.1.0 by itself after 3 failures. Copy the log. You can leave 0.1.0 installed, because a fixed 0.1.2 can still arrive. |
| Updates work after sign-in, but not before | The network needs a sign-in. Use a cable, or save the Wi-Fi for all users, then restart and look again. **Do not leave it like this.** |
| The proof shows `PROBLEM`, `NOT VERIFIED` or software encoding | Not a reason to stop. Take the report and log with you. |

If you give up, type `6` to uninstall. The PC is then as before, apart from the proof's results and the downloaded file.

## 5. After the visit

**Publish an update:** the same steps as for 0.1.1, with the next number. The host checks every 15 minutes and needs nobody signed in.

**Test one rollback on purpose,** while your other remote access works:

1. In `crates/host/src/win/roles.rs`, add this as the first lines inside `pub fn main() -> u8 {`:

   ```rust
       if std::env::args().count() == 2 {
           return FAILED;
       }
   ```

   The host then ends as soon as the service starts it. The release command's own checks still pass.
2. Raise the version to the next number, commit all of it, push and publish. The install test on GitHub will fail this time, which is expected.
3. Within about 15 minutes, the host's log shows `Installed version` with that number, three failures, and `Switching to version` with the version before it. The last part takes about a minute.
4. Take the three lines out, raise the version to the next number again and publish. The host installs it, because it is newer than the one that failed.

**Restart, do not shut down.** With Windows' Fast Startup, *Shut down* does not start the service afresh. *Restart* does.

**Logs** need an administrator:

- `C:\ProgramData\WR-Connect\logs\keeper.log`, and `keeper.old.log` for older lines
- `host.log` and `host.old.log` in the same folder: when a computer connected and left, how the video was, and what went wrong. If nobody can connect, look here first. `The user helper works.` comes only after somebody signs in. That part is for sound and the clipboard, and everything else works without it
- If they are missing or old, look in `C:\Program Files\WR-Connect\data\logs`. The service uses that folder when it cannot trust the normal one.
- If the service itself fails: Event Viewer > Windows Logs > Application, source `WR-Connect`

**The host key** is what lets your other computers in. **Anyone who has it and can reach the host over the network controls the whole PC**, also when nobody is signed in. Treat it like the PC's administrator password:

1. On the host, start the newest `wr-connect-host.exe` and choose **Show the host key**. It needs administrator rights.
2. Type or paste the 72 digits into WR-Connect on each computer that may control the host. Mistakes are noticed. Then close the window.
3. Do not send the key in a message or keep a photo of it. You can always show it again.

- **If somebody else may have it:** delete `C:\ProgramData\WR-Connect\host.key` as an administrator, restart the PC, show the new key and enter it on each computer again. The old one then opens nothing.
- **If it says that this installation did not make the key,** somebody put that file there. Do the same.
- Uninstalling deletes the key. Repairing and updating keep it.

**Who can connect.** Normally only your computers in Tailscale. To let computers in the same network connect without it, make the file `C:\ProgramData\WR-Connect\host.json` as an administrator with this in it:

```json
{"lan": true}
```

A `"port"` can be there too. Without one it is 47850. The host notices a change within seconds, and corrects its firewall rule itself.

**Try the host without installing it,** on a PC with a monitor, for a client on that same PC:

```powershell
cargo run -p wr-connect-host -- console target\console
```

The key is in `host.key` in that folder. The client's keyboard and mouse do nothing, because they would come back to the client. Add `--input` to let them. Ctrl+C ends it.

**Repair:** download the **newest** release on the host, start it and choose `1`. It replaces damaged files and turns the service back on. An older file also works, but it puts back the older service and signing keys. The host program then updates itself again. The service does not.

**Uninstall:** start the newest downloaded copy, not the one in `C:\Program Files`, and choose `6`. It removes the service, the programs, the settings, the host key, the logs and the firewall rule. The 0.1.0 program does not know the firewall rule and leaves it there.

## 6. What would still need a visit

Or other remote access that can answer a UAC prompt:

- The service itself (the keeper) is broken or needs a fix. Updates replace only the host program until that part is built.
- Both signing keys are lost, or a key must be replaced.
- The repo or your GitHub user name changed and the old address no longer works.
- Smart App Control or antivirus starts to block the programs.
- The PC is off, asleep, without network, or stuck before Windows starts, such as at a BitLocker or BIOS prompt.
- Windows itself is broken, or its disk is full or failing.
- Both installed versions fail **and** no fixed release can be downloaded.

A release that works well enough to stay running for 5 minutes, but does its job badly, is **not** rolled back. Fix that with a newer release.
