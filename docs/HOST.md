# Owner's guide: keys, releases and the host PC

Commands are for PowerShell. "Laptop" is where you build and sign. "Host" is the PC that is hard to visit.

**Whoever has a signing key, its passphrase and your GitHub account can run anything on the host with full rights.** Keep the laptop clean and locked. Never put a `.key` file in the repo, in cloud storage or in a message.

## 1. Set up the host

In this order, at the host. **Not proven yet:** that after a restart you can connect before anyone signs in (section 2).

1. **Get another way in** that does not use WR-Connect, preferably not Tailscale either, and ask someone near the host who can press its power button. *Works:* from elsewhere, after a restart, it reaches the login screen and can answer a UAC prompt. Keep it until section 2 and several real updates have succeeded.
2. **Smart App Control** (Windows Security > App & browser control): if it is **On** or **Evaluation**, stop. Do not turn it off for this.
3. **BIOS:** set the PC to turn on whenever power returns (often called *Restore on AC power loss*), with no password at startup. *Works:* shut down, unplug, wait a minute, plug in: it starts by itself.
4. **Nothing may wait before Windows:** no BitLocker startup PIN or USB key, and no boot menu that waits for a choice. If **Settings** > **Privacy & security** > **Device encryption** or **BitLocker** is on, keep the recovery key somewhere else: a firmware change can make the PC ask for it. *Works:* a restart reaches the login screen untouched.
5. **Never sleep:** **Settings** > **System** > **Power** (or **Power & battery**) > **Screen, sleep, & hibernate timeouts** > **Make my device sleep after**: **Never** when plugged in, and hibernate too if listed. *Works:* connect after an idle hour.
6. **Network before sign-in:** use a cable. Wi-Fi must be saved for all users (`netsh wlan show profiles` lists it as **All User Profile**) and need no sign-in web page. *Works:* section 2.
7. **Tailscale:** install it, sign in, and in the [admin console](https://login.tailscale.com/admin/machines) use the menu at the far right of the host > **Disable Key Expiry**.
8. **Install WR-Connect** from your own Windows account. Note the release's SHA-256 (section 4), then download `wr-connect-host.exe` from the newest release on the Releases page, not from *Actions* (those trust a test key). It must match that SHA-256, not one from the website:

   ```powershell
   (Get-FileHash "$env:USERPROFILE\Downloads\wr-connect-host.exe").Hash.ToLower()
   ```

   Double-click it, choose **More info** > **Run anyway** at **Windows protected your PC**, type `1` and Enter, then **Yes**. *Works:* `is installed, and its service is running.`
9. **Run unattended:** say yes when the installer offers it, or use the Tailscale icon by the clock > **Preferences** > **Run unattended**. From then on only your Windows account can change Tailscale's settings. *Works:* **Status** (`2`) says `Run unattended: on` and `Key expiry: off`.
10. **The key:** enter it on your client (section 3). *Works:* you see the host and can type on it. There, `tailscale ping <host>` should end `via` an address: `via DERP` means relayed, which may be too slow for 1080p60.
11. **Monitor:** leave it on, or plug in a dummy plug (HDMI or DisplayPort) instead. *Works:* switch the monitor off, then connect again: there is a picture.
12. **Windows Update:** under **Settings** > **Windows Update** > **Advanced options** > **Active hours**, set the hours the PC is used. This times restarts; it does not stop them. *Works:* after the next update restart, you can still connect.
13. **People who share the PC:** ask them to **Restart**, not shut down, and not to unplug it, put it to sleep or disconnect Tailscale. *Works:* tell each of them.
14. **Restart test:** do section 2.
15. **Updates:** publish the next release (section 4). *Works:* with nobody connected, `keeper.log` (section 3) shows `Installed version` within about 2 minutes.
16. **Guests,** only if wanted: [invite them](#invite-someone).

Never disable UAC, the lock screen, Defender or the firewall, store the Windows password, or set up automatic sign-in to get around a step. WR-Connect adds the one firewall rule it needs. It does not get around anti-cheat, and protected video shows black.

Run the installer again for a repair, new keys or a newer keeper.

| What you see | What to do |
|---|---|
| Windows blocks it with no **Run anyway**, or asks `Install anyway?` | Stop. Do not turn protection off. |
| `its service is NOT running` | Wait a minute, check Status (`2`), then install again. If it still fails, copy the log and uninstall. |
| `is still running. Close other WR-Connect windows` | Close them or restart the PC, then install again. |
| `The update server could not be reached` | Check the internet connection. It retries every minute. |
| `could not prove who it is` | Set the PC's clock. If it is right, a network filter or antivirus is reading secure traffic. |
| `answered with error 404` | The release is missing or not public. Run `verify`. |
| `not signed with either of this program's signing keys` | Install the newest release by hand. If it still says this, uninstall. |
| `Version X.Y.Z failed: ...` | After 3 failures it goes back by itself. Copy the log and publish a fix. |

## 2. Restart and login-screen test

**Until this passes and several real updates have succeeded, do not let WR-Connect be your only way into the host.** Connecting after a restart has worked. Still to show: that it works before anyone signs in, and that an update check succeeds then. Sit at the host, with about 15 minutes.

1. Close private things and turn the monitor on. Start `wr-connect-host.exe`, type `3`, **take a photo of the steps** (signing out closes the window), then type `y`.
2. Do the steps in the photo. [proof/README.md](../proof/README.md) has more help. Skip its copying and terminal steps.
3. At the restart, sign out first, then choose **Restart** on the login screen. When it is back, press Space once and wait **3 minutes**. **Note the time when you sign in.**
4. In **Terminal (Admin)**:

   ```powershell
   Get-Content "C:\ProgramData\WR-Connect\logs\keeper.log" -Tail 30
   ```

5. After the last `keeper ... started`, `No update to install.` must have **a time before you signed in**. If updates work only after sign-in, the network needs a sign-in: use a cable, or save the Wi-Fi for all users, and test again.
6. Start the program again, type `4`, read the `RESULT` line and type `y` to copy `report.txt` and `log.txt` to the desktop. Take both with you.
7. Type `5` to remove the proof. Then delete `C:\ProgramData\WR-Connect Proof`: its pictures can show private things.

## 3. Running the host

**Restart, do not shut down:** with Fast Startup, *Shut down* does not start the service afresh.

**Logs** (administrator) are in `C:\ProgramData\WR-Connect\logs`: `keeper.log` for updates, `host.log` for connections. If missing or old, look in `C:\Program Files\WR-Connect\data\logs`. Service failures are in Event Viewer > Application, source `WR-Connect`.

**The host key controls the whole PC** for anyone who can reach the host. Treat it like the administrator password. Choose **Show the host key** in the program. On each client, start WR-Connect, choose **Enter an address**, enter the host's address and the 72 digits, and choose **Connect**. The client saves the key once the host has accepted it, for that Windows user alone. Do not send or photograph it. **If it may have leaked,** or the host says this installation did not make it: delete `C:\ProgramData\WR-Connect\host.key` as administrator, restart, and enter the new key on each client with **Change host**.

**Who can connect:** your computers in Tailscale. To allow the local network too, make `C:\ProgramData\WR-Connect\host.json` as administrator containing `{"lan": true}`. A `"port"` can be there too (default 47850).

### Invite someone

The guest needs no Tailscale and no account, only `WR-Connect-Setup.exe` and one invite.

**Before the first guest,** change Tailscale's access rules so that guests reach only the host's port, and decide whether the host may reach your other devices.

1. On your client, choose **Invite someone**. It links to Tailscale's Keys page and says what to choose there: 1 day, the tag `tag:wr-guest`, not reusable, not ephemeral.
2. Paste the new key and choose **Copy invite**. Send the invite privately: it holds the host key, and until it is used, whoever has it can control the host. If it went to the wrong person, revoke the key on the Keys page at once and make a new host key.
3. The guest starts WR-Connect, which asks for the invite, pastes it and chooses **Connect**. From then on, **Connect** is enough.

To remove a guest, choose **Remove** for their `wr-guest` under **Machines** in Tailscale's console. They still have the host key, but no way to the host.

**Try the host without installing,** for a client on the same PC (add `--input` to allow keyboard and mouse):

```powershell
cargo run -p wr-connect-host -- console target\console
```

**Rollback drill,** while your other remote access works:

1. In `crates/host/src/win/roles.rs`, add this as the first lines inside `pub fn main() -> u8 {`:

   ```rust
       if std::env::args().count() == 2 {
           return FAILED;
       }
   ```

2. Raise the version, commit all, push and publish. If the GitHub install test runs, it fails, as expected.
3. Within a few minutes (about 15 with an older keeper), `keeper.log` shows `Installed version`, three failures, and `Switching to version` with the previous one.
4. Remove the three lines, raise the version again and publish.

**Uninstall:** start the newest downloaded copy, not the one in `C:\Program Files`, and choose `6`. It also removes the host key, settings and logs.

## 4. Releases

1. Commit on `main` and push. Under **Actions**, the newest **Host install test** must be green. It runs by itself only after installer, keeper or updater changes. You can start it there by hand.
2. The client's libraries and Go, which builds the guest program, must be in `third_party`. If one is missing, `publish` says at once which command (`fetch-libraries.ps1`) fetches them. The first build of the guest program also downloads its parts. After changing a version in `crates/client/fetch-libraries.ps1`, also renew the hashes in `crates/client/windows-libraries.sha256` and the versions in `crates/release/notices/head.txt`.
3. Raise `version` in the main `Cargo.toml`, in small steps (the host never goes back to a lower number). Then:

   ```powershell
   cargo check
   git add Cargo.toml Cargo.lock
   git commit -m "Version X.Y.Z"
   git push
   cargo run -p wr-connect-release -- publish
   ```

4. It lists the commits since the last release. Anyone can put your name on one, so check what each says. If one is not yours, press **Ctrl+C** and find out why.
5. It asks for the passphrase twice. At **Your confirmation**, note the host's SHA-256 if you may install by hand, then type the version number.
6. Wait for `is published, and its public download is correct.`

`check` in place of `publish` does everything except signing and uploading. `verify` checks the newest release and changes nothing. Make releases only with this command, never on the GitHub website.

A release holds the host program, the client's `WR-Connect-Setup.exe` and the licences of the parts made by others.

The host installs a release by itself, with nobody signed in. It checks every minute. A host with an older keeper checks every 15 minutes until you run a newer installer on it once, because the keeper cannot update itself.

| Message | What to do |
|---|---|
| `Nothing was published.` | Safe. Fix the reason given. |
| `... public signing key is missing from this build.` | Put the public keys in `crates/update/src/keys.rs` (section 5). |
| `main here and main on GitHub differ.` | Push. If GitHub has commits you did not make, stop and find out why. |
| `IS PUBLISHED, but its public download is not checked yet.` | GitHub was slow. Run `verify` later. |
| `was public for a moment and has been taken back.` | Use a new version number. |
| `could not be taken back`, `NOT KNOWN` or `IS WRONG` | Do what it says at once. It prints the exact command. |

**Version rule:** once `Tagging the source` has started, never use that number again, unless the message says `You can try again with the same version`. Leave the old tag alone.

## 5. Keys and accounts

The main key is `%USERPROFILE%\WR-Connect-signing\main.key`. The backup is `backup.key` on a USB stick, kept offline and away from the laptop.

Keep two-factor authentication on for GitHub and its email account, with recovery codes off the laptop. Keep release immutability on (repo **Settings** > **Releases**). Do not rename the repo or your GitHub user, or make the repo private: the host looks only at `github.com/landonbakken/WR-Connect`.

| What happened | What to do |
|---|---|
| Main key or its passphrase lost | Sign with the backup: `cargo run -p wr-connect-release -- publish --key E:\backup.key`. Then replace both keys at the next chance. |
| Backup lost | Replace both keys at the next chance. |
| Both lost | No update can ever be installed. Make new keys and install by hand. |
| Laptop or a key stolen | From another device, change your GitHub password, sign out other sessions and revoke **GitHub CLI** and all tokens. Look for releases and commits that are not yours. Replace both keys soon: the host accepts the stolen one until then. |
| Key stolen **and** GitHub used by somebody else | At once, through your other remote access, in an administrator PowerShell: `Set-Service WR-Connect -StartupType Disabled; Stop-Service WR-Connect`. If a release you did not make was installed, reinstall Windows. |
| GitHub account lost for good | Updates stop. A new address needs a code change and an installer run on the host. |

On a new laptop, install Git, Rust and the GitHub CLI, run `gh auth login`, and clone the repo.

### Replace both keys

The host holds its own copy of both public keys. **An update does not change them.**

1. Rename the `WR-Connect-signing` folder, if any. Plug in an empty USB stick.
2. Pick two new passphrases of **at least 8 characters**, used nowhere else. Save them away from the stick. Nobody can recover them.
3. Open **PowerShell from the Start menu** (so no other program sees what you type), go to the repo and run `cargo run -p wr-connect-release -- keys`. Give a folder on the stick, such as `E:\`, for the backup.
4. In `crates/update/src/keys.rs`, replace `main` and `backup` with the two **public** keys it printed. Commit and push. `git diff` must show only those two lines.

   ```powershell
   git diff
   git add crates/update/src/keys.rs
   git commit -m "Add the public signing keys"
   git push
   ```

5. Run `cargo run -p wr-connect-release -- publish --key E:\backup.key`. At `The key and passphrase are right`, press **Ctrl+C**. Take the stick out.
6. Raise the version and publish. The host refuses this release, which is expected. Install it there by hand (section 1).

## 6. Install the client on another PC

Windows 10 or 11, 64-bit. It needs no administrator rights.

1. Download `WR-Connect-Setup.exe` from the newest release on the Releases page, and double-click it.
2. Windows does not know the program, because it has no paid certificate. At **Windows protected your PC**, choose **More info** > **Run anyway**. If there is no **Run anyway**, Smart App Control or a rule of the PC's owner blocks it: stop, and do not turn protection off.
3. WR-Connect opens after some seconds, and is in the Start menu from then on.

It updates itself, when it starts and at **Connect**: it shows the progress, closes, opens again and goes on to the same host. A host key that was typed and not used yet has to be typed again. If GitHub does not answer within 5 seconds, it connects without looking. While another WR-Connect window is open, it does not update.

If a new version does not start after 3 tries, WR-Connect says so and uses the one before again. It leaves that version out and takes the next one. To try the same version again, close WR-Connect and run its `WR-Connect-Setup.exe`. That is also the only way to replace `WR-Connect.exe` itself, which starts the others.

If it could not look for an update or install one, it says so and connects with the version that is there. If installing a version is cut off twice, it leaves that version out too. **If WR-Connect no longer updates itself, run the newest `WR-Connect-Setup.exe` by hand:** that repairs it, and keeps the settings and the host key.

**If the host is older**, the client shows **Updating the host...**, asks it to look for an update, and connects by itself when the host is back, for up to 3 minutes. Somebody who is connected to the host is not disconnected for that: it updates once nobody is. Meanwhile it shows what the host says about it. If the host went back from a new version, the client says why at once, and **Try again** tries that version again. A client that is newer than the newest release says so, because the host cannot follow it.

A host with 0.1.6 or older does not say that it found nothing or could not download it. Look in its `keeper.log` then (section 3).

To remove it, use **Settings** > **Apps** > **Installed apps**. It keeps the settings, the host key and what an invite gave unless you answer **Yes**.

## 7. What would still need a visit

Or other remote access that can answer a UAC prompt:

- The keeper is broken, or keys must be replaced.
- The repo address changed.
- Smart App Control or antivirus blocks the programs.
- The PC is off, asleep, offline, stuck before Windows starts, or Windows or its disk is broken.
- Both installed versions fail **and** no fixed release can be downloaded.

A release that stays running for 5 minutes but works badly is **not** rolled back. Publish a newer one.
