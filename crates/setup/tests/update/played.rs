//! The installed programs, and the made-up computer that they are on.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::{Arc, LazyLock};
use std::thread::sleep;
use std::time::Duration;
use wr_connect_keeper::update::{Download, Fetch, Release};
use wr_connect_setup::install::{By, Places, install};
use wr_connect_setup::package;
use wr_connect_setup::starter::start;
use wr_connect_setup::update::{Found, Installed, LIMITS, look, update};
use wr_connect_update::client::{UPDATE_WORD, UPDATED_WORD};
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::layout::{CLIENT_FILE, ClientLayout, GUEST_FILE, STARTER_FILE};
use wr_connect_update::manifest::{CLIENT_PACKAGE, verify_with_test_keys};
use wr_connect_update::source::CLIENT_SETUP_FILE;
use wr_connect_update::{Outcome, Version};

/// Much shorter than the real one, for clients that hang.
pub const WITHIN: Duration = Duration::from_secs(4);
/// In a version's folder, says how its client behaves.
const MODE_FILE: &str = "mode.txt";

pub fn places(root: &Path) -> Places {
    Places {
        layout: ClientLayout::new(root),
        data_folder: root.join("WR-Connect"),
        shortcut: root.join("menu/WR-Connect.lnk"),
        entry: format!("Software\\{}", root.file_name().unwrap().to_str().unwrap()),
    }
}

/// This program, which can play any part.
pub fn program() -> Vec<u8> {
    fs::read(std::env::current_exe().unwrap()).unwrap()
}

/// Only even versions have the guest program.
pub fn files(root: &Path, version: Version) -> Vec<package::File> {
    let mode = fs::read_to_string(root.join(format!("mode-{version}.txt"))).unwrap();
    let file = |name: &str, bytes| package::File {
        name: name.into(),
        bytes,
    };
    let client = match mode.as_str() {
        "garbage" => b"not a program".to_vec(),
        _ => program(),
    };
    let mut files = vec![
        file(STARTER_FILE, program()),
        file(CLIENT_FILE, client),
        file(MODE_FILE, mode.into_bytes()),
    ];
    if version.major.is_multiple_of(2) {
        files.push(file(GUEST_FILE, format!("guest {version}").into()));
    }
    files
}

fn log(root: &Path, line: &str) {
    let mut options = OpenOptions::new();
    let file = options.append(true).create(true);
    let mut file = file.open(root.join("log.txt")).unwrap();
    file.write_all(format!("{line}\n").as_bytes()).unwrap();
}

/// `None` in the test itself.
static ROOT: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let exe = std::env::current_exe().unwrap();
    let programs = exe.ancestors().find(|path| path.ends_with("Programs"))?;
    Some(programs.parent()?.to_owned())
});

/// The published files, which the test put in a folder.
struct Folder {
    folder: PathBuf,
    /// Ends the program with this code in place of answering.
    exit: Option<i32>,
}

impl Fetch for Folder {
    fn fetch(&self, what: &Download, out: &mut dyn Write) -> Outcome<()> {
        if let Some(code) = self.exit {
            exit(code);
        }
        let name = match what {
            Download::Manifest => "manifest",
            Download::Signature => "signature",
            Download::Package { .. } => "package",
        };
        let mut file = File::open(self.folder.join(name)).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, out).map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub fn check(manifest: &[u8], signature: &[u8], main: &str, backup: &str) -> Outcome<Release> {
    let manifest = verify_with_test_keys(manifest, signature, &PublicKeys { main, backup })?;
    Ok(Release {
        version: manifest.version,
        package: manifest.package(CLIENT_PACKAGE)?.clone(),
    })
}

fn verify(manifest: &[u8], signature: &[u8]) -> Outcome<Release> {
    let keys = fs::read_to_string(ROOT.as_ref().unwrap().join("keys.txt")).unwrap();
    let (main, backup) = keys.split_once('\n').unwrap();
    check(manifest, signature, main, backup)
}

/// Plays the program that this one is called. False if it is the test.
pub fn play() -> bool {
    let Some(root) = &*ROOT else { return false };
    let exe = std::env::current_exe().unwrap();
    let words: Vec<OsString> = std::env::args_os().skip(1).collect();
    let layout = places(root).layout;
    let tell = |text: &str| log(root, &format!("told {}", text.replace('\n', " ")));
    let done = match exe.file_name().unwrap().to_str().unwrap() {
        STARTER_FILE => start(&layout, &words, WITHIN, tell),
        CLIENT_SETUP_FILE => {
            assert_eq!(words[0], UPDATE_WORD);
            // Its own version is at its end.
            let bytes = program();
            let version = std::str::from_utf8(&bytes[bytes.len() - 5..]).unwrap();
            let version = version.parse().unwrap();
            // As if a virus scanner had ended it.
            if root.join("setup-dies").exists() {
                exit(9);
            }
            let work = || install(&places(root), version, &files(root, version), By::Update);
            update(&layout, &words[1..], work, tell)
        }
        CLIENT_FILE => client(root, &exe, layout, &words),
        other => panic!("unknown program {other}"),
    };
    if let Err(why) = done {
        log(root, &format!("error {why}"));
        exit(1);
    }
    true
}

fn client(root: &Path, exe: &Path, layout: ClientLayout, words: &[OsString]) -> Outcome<()> {
    let folder = exe.parent().unwrap();
    let version: Version = folder.file_name().unwrap().to_str().unwrap().parse()?;
    let shown: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
    let shown = format!("{version} {}", shown.join(" "));
    log(root, &format!("start {shown}"));
    let mut looking = None;
    match fs::read_to_string(folder.join(MODE_FILE)).unwrap().as_str() {
        "good" => {}
        "crash looking" => looking = Some(3),
        "closed looking" => looking = Some(0),
        "crash" => exit(3),
        "closed" => exit(0),
        "hang" => {
            sleep(Duration::from_secs(60));
            exit(3)
        }
        other => panic!("unknown mode {other}"),
    }
    let installed = Installed::at(layout, version, exe).ok_or("It is not installed.")?;
    let server = root.join("server");
    let to_look = server.exists() && words.first().is_none_or(|word| word != UPDATED_WORD);
    let fetch: Arc<dyn Fetch> = Arc::new(Folder {
        folder: server,
        exit: looking,
    });
    if !to_look {
        installed.prove(&fetch, verify, &LIMITS);
    }
    log(root, &format!("works {shown}"));
    if !to_look {
        return Ok(());
    }
    match look(&installed, &fetch, verify, &LIMITS, &|_| {})? {
        Found::Nothing => log(root, "nothing newer"),
        Found::NoAnswer(why) => log(root, &format!("no answer {why}")),
        Found::Ready(ready) => {
            let mut next = vec![UPDATED_WORD.into()];
            next.extend_from_slice(words);
            ready.start(&next)?;
        }
    }
    Ok(())
}
