# WR-Connect Proof

A small throwaway test for the host PC. It answers one question: can WR-Connect see, encode and
control the **UAC prompt**, the **lock screen** and the **login screen after a restart**?

Apart from the program, you need about 15 minutes and to be **sitting at the host PC**. Do not run
this test remotely, because it includes signing out and restarting.

## What it does to the PC

- It installs one temporary Windows service that runs with full rights (SYSTEM), because Windows
  hides these three screens from ordinary programs. `uninstall` removes it.
- It moves the mouse pointer 60 pixels and back, and taps the left Ctrl key. It never clicks, never
  types text, and never answers a UAC prompt.
- It saves one picture and one 10-second clip of each screen. **These can show private things**, such
  as open windows and your name. Only administrators can open the folder.
- It uses no network and changes no Windows security settings.
- It switches itself off for good after 24 hours or 10 starts, whichever is first.

## Before you start

- Save your work and close anything private. The normal desktop is also recorded, as a comparison.
- Turn the monitor on and leave it on.
- Close other remote desktop programs if you can. Windows limits how many can capture at once.

## Steps

1. **Copy** `wr-connect-proof.exe` to the **Downloads** folder of the host PC, for example with a USB
   stick. It is one file and needs nothing else.

2. **Open an administrator terminal:** right-click the Start button, choose **Terminal (Admin)**, and
   answer **Yes**. Then go to the folder:

   ```powershell
   cd "$env:USERPROFILE\Downloads"
   ```

3. **Install:**

   ```powershell
   .\wr-connect-proof.exe install
   ```

   It should say `Installed and running`. **Do not touch the mouse or keyboard for 40 seconds**
   while it tests the normal desktop.

4. **UAC prompt:** press Start, type `cmd`, right-click **Command Prompt**, and choose **Run as
   administrator**. The screen dims and Windows asks for permission. **Leave it open and touch
   nothing for 60 seconds.** Then choose **No**.

   Do not wait much longer: Windows closes the prompt by itself after about 2 minutes, which is fine.

5. **Lock screen:** press **Win+L**. Press **Space** once so the PIN or password box shows. **Touch
   nothing for 60 seconds.** Then sign in as usual.

6. **Check so far:**

   ```powershell
   .\wr-connect-proof.exe status
   ```

   *UAC prompt* and *Lock screen* should no longer say `NOT TESTED YET` or `NOT FINISHED`. If one
   does, repeat its step and wait longer.

7. **Login screen after a restart:** save your work, then **sign out first** (Start, your name, Sign
   out). On the login screen, use the power button in the corner and choose **Restart**.

   Signing out first matters. Otherwise Windows may sign you in by itself behind a locked screen, and
   that is not the login screen. Use Restart and not Shut down, which does not fully restart Windows.

8. When the login screen is back, press **Space** once so the PIN or password box shows, then **touch
   nothing for 2 minutes**. The test waits 20 seconds before it starts, and tries again if
   something was not ready. Then sign in.

9. **Get the report:** open an administrator terminal again, as in step 2, and run:

   ```powershell
   .\wr-connect-proof.exe report
   ```

   To look at the pictures and clips, copy the results to your desktop:

   ```powershell
   Copy-Item "C:\ProgramData\WR-Connect Proof" "$env:USERPROFILE\Desktop\Proof results" -Recurse
   ```

   Check that each picture shows the right screen. Send back `report.txt` and `log.txt`. They hold no
   pictures, typed text or user names. Look at the pictures and clips before sharing those.

10. **Uninstall:**

    ```powershell
    .\wr-connect-proof.exe uninstall
    ```

    The results stay until you delete them. When you no longer need them, delete
    `C:\ProgramData\WR-Connect Proof`, the copy on your desktop, and the .exe.

## Reading the result

The `RESULT` line near the top sums it up. Each screen then has its own line:

| It says | It means |
|---|---|
| `WORKS with hardware encoding` | Best result. Nothing special is needed for this screen. |
| `WORKS, but only with software encoding` | Fine too. WR-Connect will use the software encoder on this screen. The FAIL line has the exact error. |
| `WORKS with software encoding. Hardware encoding ran, but ...` | The software encoder is fine. The hardware encoder made video that could not be played back to check it. Send the report and log. |
| `NOT VERIFIED` | Video was made, but could not be played back to check it. Send the report and log. |
| `PROBLEM - did not work: ...` | Something needs a different design. Send the report and log. |
| `NOT FINISHED` | The screen closed too early. Show it again for longer. |
| `NOT TESTED YET` | The screen was never seen. Repeat its step. |

Below that is a PASS or FAIL line for the mouse, keyboard, screen capture, hardware encoding and
software encoding. `NOT VERIFIED` means the encoder ran, but its clip could not be checked, and the
line gives the reason. Software encoding says `NOT NEEDED` when hardware encoding works. If the mouse or
keyboard fails, first repeat the step without touching either, since your own movement can cause it.

## If something goes wrong

- **"Windows protected your PC" (SmartScreen):** this can appear because the program is new and not
  signed. If you copied the file yourself from your own build, choose **More info**, then **Run anyway**.
- **Windows blocks it with no way to continue:** Smart App Control or an antivirus may be on. Do not
  turn it off. Stop here and report the message.
- **"This needs administrator rights":** the terminal is not an administrator one. See step 2.
- **UAC stays `NOT TESTED YET`:** if the screen did not dim, this PC shows UAC prompts on the normal
  desktop. Do not change that setting. Report it.
- **Login after a restart stays `NOT TESTED YET`:** repeat step 7, and sign out before restarting.
- **To stop everything:** run `uninstall` in an administrator terminal. If that fails, run these, then
  restart the PC:

  ```powershell
  sc.exe stop WR-Connect-Proof
  sc.exe delete WR-Connect-Proof
  ```

  Then delete the folder `C:\Program Files\WR-Connect Proof`.
- **The PC does not get past the login screen properly:** start Windows in Safe Mode, where this
  service does not run, and use the two commands above.

## For developers

Build with `cargo build --release` in this folder. The result is
`target\release\wr-connect-proof.exe`. `selftest <folder>` tests capture and both encoders on the
normal desktop, with no installation, input or administrator rights. It saves pictures of the screen
to that folder, so delete them afterwards.
