//! The settings and the saved key. The files are in a folder of the test's own.

use std::fs;
use std::path::{Path, PathBuf};

use wr_connect_client::connect::{read_key, save_key};
use wr_connect_client::settings::{Quality, Settings};
use wr_connect_protocol::handshake::HostKey;

fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&folder);
    folder
}

#[test]
fn settings_with_bad_lines() {
    let folder = folder("saved-settings");
    let file = folder.join("client.txt");
    assert_eq!(Settings::load(&file), Settings::default());
    let changed = Settings {
        host: Some("my-pc:1234".into()),
        invited: true,
        quality: Quality::High,
        volume: 35,
        clipboard: false,
        immersive: false,
    };
    // The second time replaces the first.
    Settings::default().save(&file).unwrap();
    changed.save(&file).unwrap();
    assert_eq!(Settings::load(&file), changed);

    let key = "0123abcd".repeat(9);
    let bad = format!(
        "host={key}\nhost=a b\nquality=best\nvolume=101\nvolume=-1\nclipboard\nimmersive=\n=\n"
    );
    for bytes in [
        bad.as_bytes(),
        &[0xff; 9000],
        b"volume=99999999999999999999",
        b"",
    ] {
        fs::write(&file, bytes).unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
    }
    fs::write(&file, " volume = 5 \r\nnonsense\r\nimmersive=off").unwrap();
    let some = Settings::load(&file);
    assert_eq!(
        (some.volume, some.immersive, some.clipboard),
        (5, false, true)
    );
}

#[test]
fn the_key_file_is_private_and_replaced_as_a_whole() {
    let folder = folder("saved-key");
    let file = folder.join("host.key");
    for number in [1, 2] {
        // Left over from a computer that stopped.
        fs::create_dir_all(&folder).unwrap();
        fs::write(file.with_extension("new-key"), "half").unwrap();
        let key = HostKey::from_random([number; 32]);
        save_key(&file, &key).unwrap();
        assert!(read_key(&file).unwrap().to_text() == key.to_text());
        assert_private(&file);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }
}

#[cfg(unix)]
fn assert_private(file: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// Only Windows and one user are let in, and nothing comes from the folder.
#[cfg(windows)]
fn assert_private(file: &Path) {
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    use windows::core::{HSTRING, PWSTR};

    let mut about = PSECURITY_DESCRIPTOR::default();
    let mut text = PWSTR::null();
    // SAFETY: valid out pointers. What Windows allocates is left for the end of the test.
    let access = unsafe {
        let name = HSTRING::from(file);
        let what = DACL_SECURITY_INFORMATION;
        let found = GetNamedSecurityInfoW(
            &name,
            SE_FILE_OBJECT,
            what,
            None,
            None,
            None,
            None,
            &mut about,
        );
        found.ok().unwrap();
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            about,
            SDDL_REVISION_1,
            what,
            &mut text,
            None,
        )
        .unwrap();
        text.to_string().unwrap()
    };
    let user = access.strip_prefix("D:P(A;;FA;;;SY)(A;;FA;;;");
    let user = user.and_then(|rest| rest.strip_suffix(')'));
    // The built-in administrator, who runs this on GitHub, is written as LA.
    let one = |user: &str| user == "LA" || user.starts_with("S-1-5-21-") && !user.contains('(');
    assert!(user.is_some_and(one), "{access}");
}
