//! Installing, updating and removing, in temporary folders and with a made-up registry key. The
//! "client" is Windows' `ping.exe`, because some tests need one that runs.
#![cfg(windows)]

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use wr_connect_setup::install::{
    By, Places, current, install, lock, remove_starter_after_exit, trial,
};
use wr_connect_setup::package::{File, pack, unpack};
use wr_connect_setup::starter::start;
use wr_connect_setup::uninstall::uninstall;
use wr_connect_setup::windows_parts::{
    remove_entry, remove_shortcut, save_shortcut, shortcut_target, system32,
};
use wr_connect_update::Version;
use wr_connect_update::layout::{CLIENT_FILE, ClientLayout, GUEST_FILE, STARTER_FILE};

const NO_WINDOW: u32 = 0x0800_0000;

/// All of it is deleted at the end of the test.
struct Pc {
    folder: PathBuf,
    places: Places,
}

impl Pc {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wr-connect-setup-test-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(&name);
        fs::create_dir(&folder).unwrap();
        fs::create_dir(folder.join("menu")).unwrap();
        let places = Places {
            layout: ClientLayout::new(&folder),
            data_folder: folder.join("WR-Connect"),
            shortcut: folder.join("menu/WR-Connect.lnk"),
            entry: format!("Software\\{name}"),
        };
        Self { folder, places }
    }

    fn install(&self, number: u32) -> Result<(), String> {
        install(&self.places, version(number), &files(number), By::Hand)
    }

    fn current(&self) -> Option<Version> {
        current(&self.places.layout)
    }

    fn version(&self, number: u32) -> PathBuf {
        self.places.layout.version_folder(version(number))
    }

    /// Whether this version is complete, and the one that is started.
    fn has(&self, number: u32) -> bool {
        let there = files(number)
            .iter()
            .filter(|file| file.name != STARTER_FILE)
            .all(|file| fs::read(self.version(number).join(&file.name)).unwrap() == file.bytes);
        there && self.current() == Some(version(number))
    }

    fn versions(&self) -> Vec<String> {
        names(&self.places.layout.versions_folder())
    }

    fn entry(&self) -> Option<String> {
        let key = format!("HKCU\\{}", self.places.entry);
        let output = Command::new(system32().unwrap().join("reg.exe"))
            .args(["query", &key])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        output.status.success().then_some(text)
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = remove_entry(&self.places.entry);
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn version(number: u32) -> Version {
    format!("{number}.0.0").parse().unwrap()
}

fn ping() -> Vec<u8> {
    fs::read(system32().unwrap().join("ping.exe")).unwrap()
}

/// Each version has other contents, and a library that the others do not have. Only even ones have the
/// guest program, so each update and each way back either adds or removes it.
fn files(number: u32) -> Vec<File> {
    let file = |name: &str, bytes: Vec<u8>| File {
        name: name.into(),
        bytes,
    };
    let mut client = ping();
    client.push(number as u8);
    let guest = client.clone();
    let mut files = vec![
        file(STARTER_FILE, format!("starter {number}").into()),
        file(CLIENT_FILE, client),
        file(&format!("library-{number}.dll"), vec![number as u8; 5000]),
    ];
    if number.is_multiple_of(2) {
        files.push(file(GUEST_FILE, guest));
    }
    files
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn runs_for_seconds(exe: &Path, seconds: u32) -> Child {
    Command::new(exe)
        .args(["-n", &seconds.to_string(), "127.0.0.1"])
        .stdout(Stdio::null())
        .creation_flags(NO_WINDOW)
        .spawn()
        .unwrap()
}

/// A link to a folder, which needs no special rights.
fn junction(link: &Path, to: &Path) {
    let done = Command::new(system32().unwrap().join("cmd.exe"))
        .args(["/c", "mklink", "/J"])
        .args([link, to])
        .stdout(Stdio::null())
        .status();
    assert!(done.unwrap().success());
}

/// Also if its path is written in another way than in the shortcut, but no other program's shortcut.
#[test]
fn only_its_own_shortcut_is_deleted() {
    let pc = Pc::new();
    pc.install(1).unwrap();
    let shortcut = &pc.places.shortcut;
    remove_shortcut(shortcut, &pc.version(1).join(CLIENT_FILE)).unwrap();
    assert!(shortcut.exists());
    let other_way = pc.folder.join("menu/..");
    let exe = ClientLayout::new(&other_way).starter_exe();
    remove_shortcut(shortcut, &exe).unwrap();
    assert!(!shortcut.exists());
}

#[test]
fn installs_updates_and_uninstalls() {
    let pc = Pc::new();
    let layout = &pc.places.layout;
    pc.install(1).unwrap();
    assert!(pc.has(1));
    assert_eq!(names(&pc.folder.join("menu")), ["WR-Connect.lnk"]);
    // Windows may give it in another form, such as with long names.
    let target = shortcut_target(&pc.places.shortcut).unwrap();
    assert_eq!(fs::read(target).unwrap(), b"starter 1");
    let entry = pc.entry().unwrap();
    let remove = format!("\"{}\" --uninstall", layout.starter_exe().display());
    assert!(
        entry.contains(&remove) && entry.contains("1.0.0"),
        "{entry}"
    );

    pc.install(2).unwrap();
    assert!(pc.has(2));
    let there = |number| pc.version(number).join(GUEST_FILE).exists();
    assert!(there(2) && !there(1));
    // The old one stays to go back to, and nothing unfinished.
    assert_eq!(pc.versions(), ["1.0.0", "2.0.0"]);
    assert_eq!(trial(layout).unwrap().to_string(), "2.0.0 1.0.0 0");
    assert_eq!(
        names(&layout.program_folder),
        ["WR-Connect.exe", "current.txt", "trial.txt", "versions"]
    );
    assert_eq!(fs::read(layout.starter_exe()).unwrap(), b"starter 2");
    assert!(pc.entry().unwrap().contains("2.0.0"));
    // 2 did not show yet that it starts, so 1 stays the one to go back to.
    pc.install(3).unwrap();
    assert_eq!(pc.versions(), ["1.0.0", "3.0.0"]);
    // 3 did. An update leaves the starter as it is.
    fs::remove_file(layout.trial_file()).unwrap();
    install(&pc.places, version(4), &files(4), By::Update).unwrap();
    assert_eq!(pc.versions(), ["3.0.0", "4.0.0"]);
    assert_eq!(trial(layout).unwrap().to_string(), "4.0.0 3.0.0 0");
    assert_eq!(fs::read(layout.starter_exe()).unwrap(), b"starter 3");
    fs::write(layout.refused_file(), "5.0.0").unwrap();
    fs::write(layout.tried_file(), "5.0.0 1").unwrap();
    fs::create_dir(layout.update_folder()).unwrap();
    fs::write(layout.update_exe(), "").unwrap();

    // Settings, key and copied files stay unless asked.
    let data = &pc.places.data_folder;
    fs::create_dir_all(data.join("Copied/1")).unwrap();
    fs::create_dir_all(data.join("guest/files")).unwrap();
    let ours = [
        "client.txt",
        "host.key",
        "Copied/1/a.txt",
        "guest/tailscaled.state",
        "guest/tailscaled.state.old",
        "guest/files/a.txt",
        "guest.lock",
        "not ours.txt",
    ];
    for name in ours {
        fs::write(data.join(name), name).unwrap();
    }
    uninstall(&pc.places, false).unwrap();
    assert!(!pc.places.shortcut.exists() && pc.entry().is_none());
    // The starter is running then, and is deleted after it ends.
    assert_eq!(names(&layout.program_folder), ["WR-Connect.exe"]);
    assert!(ours.iter().all(|name| data.join(name).exists()));

    pc.install(2).unwrap();
    assert!(trial(layout).is_none());
    uninstall(&pc.places, true).unwrap();
    assert_eq!(names(data), ["not ours.txt"]);
    // A second time finds nothing to do.
    uninstall(&pc.places, true).unwrap();
}

#[test]
fn changes_nothing_while_the_client_runs() {
    let pc = Pc::new();
    pc.install(1).unwrap();
    let mut client = runs_for_seconds(&pc.version(1).join(CLIENT_FILE), 60);
    let update = pc.install(2);
    let repair = pc.install(1);
    let removal = uninstall(&pc.places, true);
    client.kill().unwrap();
    client.wait().unwrap();
    for result in [update, repair, removal] {
        let why = result.unwrap_err();
        assert!(why.contains("is open") && why.contains("Nothing was changed"));
    }
    assert!(pc.has(1) && pc.entry().is_some());
    assert_eq!(pc.versions(), ["1.0.0"]);
    pc.install(2).unwrap();
    assert!(pc.has(2));
}

#[test]
fn changes_nothing_while_the_guest_program_runs() {
    let pc = Pc::new();
    pc.install(2).unwrap();
    let mut guest = runs_for_seconds(&pc.version(2).join(GUEST_FILE), 60);
    let update = install(&pc.places, version(3), &files(3), By::Update);
    let removal = uninstall(&pc.places, true);
    guest.kill().unwrap();
    guest.wait().unwrap();
    for result in [update, removal] {
        assert!(result.unwrap_err().contains("is open"));
    }
    assert!(pc.has(2) && pc.versions() == ["2.0.0"]);

    // It ends a moment after its client, which is waited for.
    let mut guest = runs_for_seconds(&pc.version(2).join(GUEST_FILE), 3);
    pc.install(3).unwrap();
    assert!(guest.try_wait().unwrap().is_some());
    assert!(pc.has(3));
}

#[test]
fn guest_keys_in_use_are_not_half_deleted() {
    let pc = Pc::new();
    let guest = pc.places.data_folder.join("guest");
    fs::create_dir_all(&guest).unwrap();
    fs::write(guest.join("tailscaled.state"), "").unwrap();
    // As the client opens it, here one that was not installed.
    let lock = pc.places.data_folder.join("guest.lock");
    let held = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(&lock)
        .unwrap();
    assert!(
        uninstall(&pc.places, true)
            .unwrap_err()
            .contains("guest.lock")
    );
    assert!(guest.join("tailscaled.state").exists());
    drop(held);
    uninstall(&pc.places, true).unwrap();
    assert!(!pc.places.data_folder.exists());
}

#[test]
fn a_failure_halfway_leaves_the_old_version() {
    // Something of another program is in the way of the new folder.
    let pc = Pc::new();
    pc.install(1).unwrap();
    let blocked = pc.places.layout.new_version_folder(version(2));
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("not ours.txt"), "").unwrap();
    assert!(pc.install(2).unwrap_err().contains("not from WR-Connect"));
    assert!(pc.has(1));
    assert!(blocked.join("not ours.txt").exists());
    fs::remove_file(blocked.join("not ours.txt")).unwrap();
    pc.install(2).unwrap();
    assert!(pc.has(2));

    // The new version is written, but cannot be made the current one.
    let pc = Pc::new();
    pc.install(1).unwrap();
    let blocked = pc.places.layout.program_folder.join("current.txt.new");
    fs::create_dir(&blocked).unwrap();
    pc.install(2).unwrap_err();
    assert!(pc.has(1));
    fs::remove_dir(&blocked).unwrap();
    pc.install(2).unwrap();
    assert!(pc.has(2));
    assert_eq!(pc.versions(), ["1.0.0", "2.0.0"]);

    // Only the shortcut fails.
    let pc = Pc::new();
    fs::remove_dir(pc.folder.join("menu")).unwrap();
    let why = pc.install(1).unwrap_err();
    assert!(why.contains("is installed, but") && why.contains("shortcut"));
    assert!(pc.has(1));
}

#[test]
fn goes_on_after_a_power_cut() {
    let pc = Pc::new();
    pc.install(1).unwrap();
    // The list is written first, so what belongs to the half-written folder is known.
    let new = pc.places.layout.new_version_folder(version(2));
    pc.install(2).unwrap();
    fs::rename(pc.version(2), &new).unwrap();
    fs::remove_file(new.join("library-2.dll")).unwrap();
    fs::write(new.join(CLIENT_FILE), "half").unwrap();
    pc.install(2).unwrap();
    assert!(pc.has(2));
    assert_eq!(pc.versions(), ["1.0.0", "2.0.0"]);

    // Half deleted.
    fs::remove_file(pc.version(2).join(CLIENT_FILE)).unwrap();
    pc.install(3).unwrap();
    assert!(pc.has(3));
    assert_eq!(pc.versions(), ["1.0.0", "3.0.0"]);
}

#[test]
fn repairs_the_same_version_and_refuses_an_older_one() {
    let pc = Pc::new();
    pc.install(2).unwrap();
    fs::write(pc.version(2).join("library-2.dll"), "damaged").unwrap();
    pc.install(2).unwrap();
    assert!(pc.has(2));

    let why = pc.install(1).unwrap_err();
    assert!(why.contains("already installed"), "{why}");
    assert!(pc.has(2));
    assert_eq!(pc.versions(), ["2.0.0"]);
    // But the newer one does not work without its program.
    fs::remove_file(pc.version(2).join(CLIENT_FILE)).unwrap();
    assert!(
        start(&pc.places.layout, &[], Duration::ZERO, |_| {})
            .unwrap_err()
            .contains("Install it again")
    );
    pc.install(1).unwrap();
    assert!(pc.has(1));
}

#[test]
fn only_one_at_a_time() {
    let pc = Pc::new();
    pc.install(1).unwrap();
    let held = lock(&pc.places.layout).unwrap();
    assert!(pc.install(2).unwrap_err().contains("already being"));
    drop(held);
    pc.install(2).unwrap();
}

#[test]
fn links_are_not_followed_and_other_files_are_kept() {
    let pc = Pc::new();
    let layout = &pc.places.layout;
    let theirs = pc.folder.join("theirs");
    fs::create_dir(&theirs).unwrap();
    fs::write(theirs.join("precious.txt"), "").unwrap();
    fs::create_dir(pc.folder.join("Programs")).unwrap();
    junction(&layout.program_folder, &theirs);
    assert!(pc.install(1).unwrap_err().contains("is a link"));
    assert!(
        uninstall(&pc.places, true)
            .unwrap_err()
            .contains("is a link")
    );
    assert_eq!(names(&theirs), ["precious.txt"]);
    fs::remove_dir(&layout.program_folder).unwrap();

    pc.install(1).unwrap();
    // A list that was tampered with names no file outside its folder.
    let list = pc.version(1).join("contents.txt");
    let mut text = fs::read_to_string(&list).unwrap();
    text += "00  ..\\..\\..\\..\\theirs\\precious.txt\n00  ../../../../theirs/precious.txt\n";
    fs::write(&list, text).unwrap();
    fs::write(pc.version(1).join("mine.txt"), "").unwrap();
    // Not a version, so not from here.
    fs::create_dir(layout.versions_folder().join("backup")).unwrap();
    fs::create_dir_all(pc.places.data_folder.join("Copied")).unwrap();
    junction(&pc.places.data_folder.join("Copied").join("link"), &theirs);
    // The guest's folder is a link itself, and then has one in it.
    let guest = pc.places.data_folder.join("guest");
    junction(&guest, &theirs);
    let why = uninstall(&pc.places, true).unwrap_err();
    assert!(why.contains("guest") && why.contains("is a link"), "{why}");
    assert_eq!(names(&theirs), ["precious.txt"]);
    fs::remove_dir(&guest).unwrap();
    fs::create_dir(&guest).unwrap();
    junction(&guest.join("link"), &theirs);
    // Somebody else's shortcut with the same name.
    save_shortcut(&pc.places.shortcut, &theirs.join("precious.txt")).unwrap();

    uninstall(&pc.places, true).unwrap();
    assert_eq!(names(&theirs), ["precious.txt"]);
    assert_eq!(names(&pc.version(1)), ["mine.txt"]);
    assert_eq!(pc.versions(), ["1.0.0", "backup"]);
    assert!(!pc.places.data_folder.exists() && pc.places.shortcut.exists());
}

#[test]
fn the_starter_is_deleted_after_it_ends() {
    let pc = Pc::new();
    let mut files = files(1);
    files[0].bytes = ping();
    install(&pc.places, version(1), &files, By::Hand).unwrap();
    let layout = &pc.places.layout;
    let mut starter = runs_for_seconds(&layout.starter_exe(), 3);
    uninstall(&pc.places, false).unwrap();
    remove_starter_after_exit(layout, &system32().unwrap()).unwrap();
    assert!(layout.starter_exe().exists());
    starter.wait().unwrap();
    let until = Instant::now() + Duration::from_secs(15);
    while layout.program_folder.exists() {
        assert!(Instant::now() < until, "it was not deleted");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(pc.folder.join("Programs").exists());
}

#[test]
fn installing_again_before_the_starter_is_deleted_keeps_it() {
    let mut files = files(1);
    files[0].bytes = ping();
    // While its last message is open.
    let pc = Pc::new();
    let layout = &pc.places.layout;
    install(&pc.places, version(1), &files, By::Hand).unwrap();
    let mut starter = runs_for_seconds(&layout.starter_exe(), 3);
    uninstall(&pc.places, false).unwrap();
    remove_starter_after_exit(layout, &system32().unwrap()).unwrap();
    install(&pc.places, version(1), &files, By::Hand).unwrap();
    starter.wait().unwrap();

    // While a setup program is between writing the starter and the current version.
    let other = Pc::new();
    let halfway = &other.places.layout;
    install(&other.places, version(1), &files, By::Hand).unwrap();
    uninstall(&other.places, false).unwrap();
    let held = lock(halfway).unwrap();
    remove_starter_after_exit(halfway, &system32().unwrap()).unwrap();

    std::thread::sleep(Duration::from_secs(4));
    assert!(fs::read(layout.starter_exe()).unwrap() == files[0].bytes);
    assert!(pc.has(1));
    assert!(halfway.starter_exe().exists());
    // That one gave up, so the starter goes after all.
    drop(held);
    let until = Instant::now() + Duration::from_secs(15);
    while halfway.program_folder.exists() {
        assert!(Instant::now() < until, "it was not deleted");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_repair_keeps_a_file_that_is_not_from_here() {
    // Also when the list of our own files is what is damaged.
    for damaged in ["library-1.dll", "contents.txt"] {
        let pc = Pc::new();
        pc.install(1).unwrap();
        fs::write(pc.version(1).join(damaged), "damaged").unwrap();
        fs::write(pc.version(1).join("mine.txt"), "mine").unwrap();
        pc.install(1).unwrap();
        assert!(pc.has(1), "{damaged}");
        let old = pc.places.layout.versions_folder().join("1.0.0.old");
        assert_eq!(names(&old), ["mine.txt"], "{damaged}");

        // It is in the way of the next repair, which then changes nothing.
        fs::write(pc.version(1).join("library-1.dll"), "damaged").unwrap();
        let why = pc.install(1).unwrap_err();
        assert!(
            why.contains("1.0.0.old") && why.contains("not from"),
            "{why}"
        );
        assert!(pc.version(1).join(CLIENT_FILE).exists());
        assert_eq!(pc.versions(), ["1.0.0", "1.0.0.old"]);
        fs::remove_file(old.join("mine.txt")).unwrap();
        pc.install(1).unwrap();
        assert!(pc.has(1));
        assert_eq!(pc.versions(), ["1.0.0"]);
    }
}

#[test]
fn a_malformed_current_version_starts_nothing_and_is_repaired() {
    let pc = Pc::new();
    pc.install(1).unwrap();
    let layout = &pc.places.layout;
    // What the first one would start.
    let outside = pc.folder.join("Programs").join("x");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join(CLIENT_FILE), ping()).unwrap();
    let long = "1".repeat(5000);
    let texts: [&[u8]; 6] = [
        b"..\\..\\x",
        b"1.0.0\\..\\1.0.0",
        b"1.0.0\n1.0.0",
        b"",
        b"\xff\xfe\0",
        long.as_bytes(),
    ];
    for text in texts {
        fs::write(layout.current_file(), text).unwrap();
        assert_eq!(pc.current(), None);
        let why = start(layout, &[], Duration::ZERO, |_| {}).unwrap_err();
        assert!(why.contains("Install it again"), "{why}");
    }
    pc.install(1).unwrap();
    assert!(pc.has(1));
}

#[test]
fn a_package_comes_out_as_it_went_in_or_not_at_all() {
    let good = pack(&files(1)).unwrap();
    assert!(unpack(&good).unwrap() == files(1));
    for at in [0, 63, 64, 100, good.len() - 1] {
        let mut bad = good.clone();
        bad[at] ^= 1;
        assert!(unpack(&bad).is_err(), "{at}");
    }
    assert!(unpack(&good[..good.len() - 1]).is_err());
    assert!(unpack(b"").is_err());

    for name in [
        "..\\x.dll",
        "a/b",
        "",
        "x.dll.",
        "c:x",
        "contents.txt",
        "WR-CONNECT.EXE",
    ] {
        let mut files = files(1);
        files[2].name = name.into();
        assert!(pack(&files).is_err(), "{name}");
    }
    for missing in [0, 1] {
        let mut files = files(1);
        files.remove(missing);
        assert!(pack(&files).is_err());
    }
}

#[test]
fn a_setup_program_without_the_client_says_so_and_shows_no_window() {
    let output = Command::new(env!("CARGO_BIN_EXE_wr-connect-setup"))
        .arg("--check")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("without the client"), "{text}");
}
