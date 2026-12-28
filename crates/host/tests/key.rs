//! The host key's file, in temporary folders only. No test prints a key.
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
use windows::core::{HSTRING, PWSTR};
use wr_connect_host::key::{
    Found, KEY_FILE, MADE_FILE, NEW_KEY_FILE, PERMISSIONS, data_folder, load_or_create,
};
use wr_connect_host::security::give_new_files_to_administrators;
use wr_connect_update::layout::Layout;

/// Only the file's owner, because the real ones would need administrator rights.
const OWNER_ONLY: &str = "D:P(A;;FA;;;OW)";

struct Temporary(PathBuf);

impl Temporary {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wr-key-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("data")).unwrap();
        fs::create_dir(path.join("program")).unwrap();
        Self(path)
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }

    fn program(&self) -> PathBuf {
        self.0.join("program")
    }

    fn key(&self) -> PathBuf {
        self.data().join(KEY_FILE)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn load(folder: &Temporary) -> Result<Found, String> {
    load_or_create(&folder.data(), &folder.program(), OWNER_ONLY)
}

fn permissions(path: &Path) -> String {
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut text = PWSTR::null();
    // SAFETY: valid out pointers. Windows allocates both results, which are freed after use.
    unsafe {
        GetNamedSecurityInfoW(
            &HSTRING::from(path.as_os_str()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut descriptor,
        )
        .ok()
        .unwrap();
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            None,
        )
        .unwrap();
        let result = text.to_string().unwrap();
        LocalFree(Some(HLOCAL(text.0.cast())));
        LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

#[test]
fn a_key_is_made_once_and_then_kept() {
    let folder = Temporary::new("once");
    let first = load(&folder).unwrap();
    assert!(first.is_new);
    let second = load(&folder).unwrap();
    assert!(!second.is_new);
    assert!(first.key.to_text() == second.key.to_text());
    assert!(fs::read_to_string(folder.key()).unwrap() == first.key.to_text());
    assert_eq!(fs::read_dir(folder.data()).unwrap().count(), 1);

    let other = load(&Temporary::new("other")).unwrap();
    assert!(other.key.to_text() != first.key.to_text());
}

#[test]
fn the_file_has_exactly_the_given_permissions() {
    let folder = Temporary::new("permissions");
    // Left by a power cut, or put there by somebody else, with looser permissions.
    fs::write(folder.data().join(NEW_KEY_FILE), "old").unwrap();
    load(&folder).unwrap();
    assert_eq!(permissions(&folder.key()), OWNER_ONLY);
    assert!(!folder.data().join(NEW_KEY_FILE).exists());
}

#[test]
fn a_damaged_key_is_reported_and_never_replaced() {
    let folder = Temporary::new("damaged");
    let text = load(&folder).unwrap().key.to_text();
    let changed = text.replacen(|c| c != '0', "0", 1);
    for damaged in [
        &b""[..],
        &text.as_bytes()[..40],
        changed.as_bytes(),
        &[0xff; 5000],
    ] {
        fs::write(folder.key(), damaged).unwrap();
        let why = load(&folder).err().unwrap();
        assert!(why.contains("is damaged"));
        assert!(why.contains("restart the PC"));
        assert!(!why.contains(&text[..8]), "The error repeats the key.");
        assert!(fs::read(folder.key()).unwrap() == damaged);
    }
    // Spacing is no damage.
    fs::write(folder.key(), format!("{}\r\n", text.replace(' ', ""))).unwrap();
    assert!(load(&folder).unwrap().key.to_text() == text);
}

#[test]
fn a_key_that_cannot_be_read_is_never_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = Temporary::new("held");
    let text = load(&folder).unwrap().key.to_text();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(folder.key())
        .unwrap();
    assert!(load(&folder).is_err());
    drop(held);
    assert!(load(&folder).unwrap().key.to_text() == text);
}

#[test]
fn a_missing_folder_is_an_error() {
    let folder = Temporary::new("missing");
    assert!(load_or_create(&folder.0.join("no"), &folder.program(), OWNER_ONLY).is_err());
}

/// Only this program's own keys count, however right the file looks.
#[test]
fn a_key_that_was_planted_is_never_used() {
    let theirs = Temporary::new("theirs");
    let text = load(&theirs).unwrap().key.to_text();
    let folder = Temporary::new("planted");
    fs::write(folder.key(), &text).unwrap();
    let refused = || {
        let why = load(&folder).err().unwrap();
        assert!(why.contains("did not make it"));
        assert!(why.contains("restart the PC"));
        assert!(!why.contains(&text[..8]), "The error repeats the key.");
        assert!(fs::read_to_string(folder.key()).unwrap() == text);
    };
    refused();
    fs::remove_file(folder.key()).unwrap();
    let own = load(&folder).unwrap();
    assert!(own.is_new && own.key.to_text() != text);
    // Also once there is a list of own keys.
    fs::write(folder.key(), &text).unwrap();
    refused();
    // The list shows no key.
    let list = fs::read_to_string(folder.program().join(MADE_FILE)).unwrap();
    assert!(!list.contains(&own.key.to_text()[..8]));
}

/// As when the service starts while the owner asks for the key.
#[test]
fn copies_that_start_together_agree_on_one_key() {
    for round in 0..20 {
        let folder = Temporary::new(&format!("together-{round}"));
        let found: Vec<_> = std::thread::scope(|scope| {
            let copies: Vec<_> = (0..4).map(|_| scope.spawn(|| load(&folder))).collect();
            copies
                .into_iter()
                .map(|copy| copy.join().unwrap())
                .collect()
        });
        let kept = load(&folder).unwrap().key.to_text();
        assert!(found.iter().all(|found| {
            // None shows a key that is not used.
            found
                .as_ref()
                .is_ok_and(|found| found.key.to_text() == kept)
        }));
        let new = found.iter().flatten().filter(|found| found.is_new).count();
        assert_eq!(new, 1);
    }
}

#[test]
fn only_a_data_folder_of_administrators_is_used() {
    let folder = Temporary::new("whose");
    let mut layout = Layout {
        program_folder: folder.program(),
        data_folder: folder.0.join("missing"),
    };
    assert!(data_folder(&layout).is_err());
    fs::write(&layout.data_folder, "not a folder").unwrap();
    assert!(data_folder(&layout).is_err());
    // This one belongs to SYSTEM.
    layout.data_folder = std::env::var_os("ProgramData").unwrap().into();
    assert_eq!(data_folder(&layout).unwrap(), layout.data_folder);
}

/// With administrator rights, as on GitHub's runners, the real permissions. Without them, that a
/// folder of somebody else is not trusted.
#[test]
fn only_administrators_count() {
    let folder = Temporary::new("owner");
    let (data, program) = (folder.data(), folder.program());
    if give_new_files_to_administrators().is_ok() {
        load_or_create(&data, &program, PERMISSIONS).unwrap();
        assert_eq!(permissions(&folder.key()), PERMISSIONS.replace("O:BA", ""));
    } else {
        let layout = Layout {
            program_folder: program.clone(),
            data_folder: data.clone(),
        };
        assert!(data_folder(&layout).is_err());
        assert!(load_or_create(&data, &program, PERMISSIONS).is_err());
        assert_eq!(fs::read_dir(&data).unwrap().count(), 0);
    }
}
