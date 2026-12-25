//! Folder safety, on temporary folders only.

use std::fs;
use std::path::{Path, PathBuf};
use wr_connect_host::files::*;

/// A new folder under the temporary folder, removed afterwards without following links.
struct Temporary(PathBuf);

impl Temporary {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wr-host-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn folder(&self, name: &str) -> PathBuf {
        // Part by part, because `mklink` does not take "/".
        let path = name
            .split('/')
            .fold(self.0.clone(), |path, part| path.join(part));
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A junction needs no special rights on Windows.
fn link(from: &Path, to: &Path) {
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([from, to])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(to, from).unwrap();
}

/// A folder to protect, holding a link to another with a file that must survive.
fn with_link(temporary: &Temporary) -> (PathBuf, PathBuf) {
    let mine = temporary.folder("mine/inner");
    let outside = temporary.folder("outside");
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    link(&mine.join("elsewhere"), &outside);
    (temporary.0.join("mine"), outside.join("keep.txt"))
}

#[test]
fn links_are_refused() {
    let temporary = Temporary::new("refuse");
    let (mine, kept) = with_link(&temporary);
    assert!(check_folder(&mine).unwrap());
    assert!(check_tree(&mine).unwrap_err().contains("is a link"));

    let root = temporary.0.join("root-link");
    link(&root, kept.parent().unwrap());
    assert!(check_folder(&root).is_err());
    assert!(remove_tree(&root).is_err());
    assert!(versions(&root).is_err());
    assert!(delete_version_folder(&root).is_err());
    assert!(kept.exists());
}

#[test]
fn missing_and_plain_folders_are_accepted() {
    let temporary = Temporary::new("plain");
    assert!(!check_folder(&temporary.0.join("missing")).unwrap());
    check_tree(&temporary.0.join("missing")).unwrap();
    remove_tree(&temporary.0.join("missing")).unwrap();
    temporary.folder("a/b");
    check_tree(&temporary.0).unwrap();
    let file = temporary.0.join("file");
    fs::write(&file, "x").unwrap();
    assert!(check_folder(&file).is_err());
}

#[test]
fn deleting_does_not_follow_links() {
    let temporary = Temporary::new("delete");
    let (mine, kept) = with_link(&temporary);
    remove_tree(&mine).unwrap();
    assert!(!mine.exists());
    assert_eq!(fs::read_to_string(kept).unwrap(), "keep");
}

#[test]
fn a_version_is_usable_only_with_a_matching_hash() {
    let temporary = Temporary::new("usable");
    let folder = temporary.folder("versions/1.2.0");
    temporary.folder("versions/1.10.0");
    temporary.folder("versions/notes");
    assert_eq!(usable(&folder), None);
    write_flushed(&folder.join("wr-connect-host.exe"), b"program").unwrap();
    assert!(holds(&folder.join("wr-connect-host.exe"), b"program"));
    assert!(!holds(&folder.join("wr-connect-host.exe"), b"other!!"));
    let hash = wr_connect_update::manifest::sha256(&b"program"[..]).unwrap();
    write_flushed(&folder.join("host.sha256"), hash.as_bytes()).unwrap();
    assert_eq!(usable(&folder), Some(hash));
    write_flushed(&folder.join("wr-connect-host.exe"), b"changed").unwrap();
    assert_eq!(usable(&folder), None);

    let found = versions(&temporary.0.join("versions")).unwrap();
    let found: Vec<String> = found.iter().map(ToString::to_string).collect();
    assert_eq!(found, ["1.2.0", "1.10.0"]);
    delete_version_folder(&folder).unwrap();
    assert!(!folder.exists());
}

#[test]
fn inside_ignores_case_but_not_whole_names() {
    let folder = Path::new("/Program Files/WR-Connect");
    assert!(is_inside(
        Path::new("/program files/wr-connect/a.exe"),
        folder
    ));
    assert!(!is_inside(
        Path::new("/Program Files/WR-Connect Proof/a.exe"),
        folder
    ));
}

#[test]
fn only_the_newest_text_results_are_copied_and_nothing_is_overwritten() {
    let temporary = Temporary::new("copy");
    let data = temporary.folder("data");
    let desktop = temporary.folder("desktop");
    assert!(copy_reports(&data, &desktop).is_err());
    for (run, text) in [
        ("run-2026-01-01-1000", "old"),
        ("run-2026-02-01-1000", "new"),
    ] {
        let run = temporary.folder(&format!("data/{run}"));
        fs::write(run.join("report.txt"), text).unwrap();
        fs::write(run.join("log.txt"), text).unwrap();
        fs::write(run.join("uac.png"), "private").unwrap();
    }
    let first = copy_reports(&data, &desktop).unwrap();
    assert_eq!(fs::read_to_string(first.join("report.txt")).unwrap(), "new");
    assert_eq!(fs::read_dir(&first).unwrap().count(), 2);
    fs::write(first.join("report.txt"), "the owner's notes").unwrap();
    let second = copy_reports(&data, &desktop).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        fs::read_to_string(first.join("report.txt")).unwrap(),
        "the owner's notes"
    );
}

#[test]
fn only_an_empty_folder_is_removed() {
    let temporary = Temporary::new("empty");
    let folder = temporary.folder("a");
    fs::write(folder.join("file"), "x").unwrap();
    remove_if_empty(&folder).unwrap();
    assert!(folder.join("file").exists());
    fs::remove_file(folder.join("file")).unwrap();
    remove_if_empty(&folder).unwrap();
    assert!(!folder.exists());
    remove_if_empty(&folder).unwrap();
}

/// Holds files open as a virus scanner might.
#[cfg(windows)]
#[test]
fn a_held_program_is_replaced_once_released_and_survives_if_not() {
    use std::os::windows::fs::OpenOptionsExt;
    let temporary = Temporary::new("held");
    let (new, old) = (temporary.0.join("new"), temporary.0.join("old"));
    // Others may read, but not write, rename or delete.
    let hold = |path: &Path| {
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(path);
        held.unwrap()
    };
    let release_soon = |file: fs::File| {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(700));
            drop(file);
        })
    };
    fs::write(&old, "old").unwrap();
    fs::write(&new, "half").unwrap();

    let releasing = release_soon(hold(&new));
    write_flushed(&new, b"new").unwrap();
    releasing.join().unwrap();

    let held = hold(&old);
    replace(&new, &old).unwrap_err();
    assert_eq!(fs::read_to_string(&old).unwrap(), "old");
    let releasing = release_soon(held);
    replace(&new, &old).unwrap();
    releasing.join().unwrap();
    assert_eq!(fs::read_to_string(&old).unwrap(), "new");
    assert!(!new.exists());
}

/// The real permission code, without an owner, which would need administrator rights.
#[cfg(windows)]
#[test]
fn permissions_are_set_but_never_through_a_link_or_second_name() {
    use wr_connect_host::security::secure_tree;
    // Signed-in users keep full control, so the test can clean up.
    const OPEN: &str = "D:P(A;OICI;FA;;;AU)";
    let temporary = Temporary::new("secure");
    let tree = temporary.folder("tree/inner");
    fs::write(tree.join("file"), "x").unwrap();
    secure_tree(&temporary.0.join("tree"), OPEN).unwrap();
    assert_eq!(fs::read_to_string(tree.join("file")).unwrap(), "x");

    let outside = temporary.folder("outside");
    fs::write(outside.join("target"), "x").unwrap();
    fs::hard_link(outside.join("target"), tree.join("second-name")).unwrap();
    let why = secure_tree(&temporary.0.join("tree"), OPEN).unwrap_err();
    assert!(why.contains("somewhere else"), "{why}");
    fs::remove_file(tree.join("second-name")).unwrap();

    link(&tree.join("elsewhere"), &outside);
    let why = secure_tree(&temporary.0.join("tree"), OPEN).unwrap_err();
    assert!(why.contains("is a link"), "{why}");
    let why = secure_tree(&tree.join("elsewhere"), OPEN).unwrap_err();
    assert!(why.contains("is a link"), "{why}");
}

/// Does its work only with administrator rights, as on GitHub's runners.
#[cfg(windows)]
#[test]
fn new_files_belong_to_administrators() {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        WinBuiltinAdministratorsSid,
    };
    if let Err(why) = wr_connect_host::security::give_new_files_to_administrators() {
        println!("Skipped: {why}");
        return;
    }
    let temporary = Temporary::new("owner");
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid out pointers. The owner points into the descriptor, which is freed after.
    unsafe {
        GetNamedSecurityInfoW(
            &windows::core::HSTRING::from(temporary.folder("new").as_os_str()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        )
        .ok()
        .unwrap();
        let right = IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool();
        LocalFree(Some(HLOCAL(descriptor.0)));
        assert!(right);
    }
}
