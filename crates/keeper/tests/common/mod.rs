// Each test file uses only some of these.
#![allow(dead_code)]

pub mod sim;

use std::fs;
use std::io::Write;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use wr_connect_keeper::update::{Download, Fetch, Release};
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::layout::Layout;
use wr_connect_update::manifest::{
    HOST_PACKAGE, MANIFEST_FORMAT, Manifest, Package, sha256, verify_with_test_keys,
};
use wr_connect_update::state::{STATE_FORMAT, State};
use wr_connect_update::{Outcome, PRODUCT, Version};

pub fn version(text: &str) -> Version {
    text.parse().unwrap()
}

pub fn state(current: &str, previous: Option<&str>, proven: Option<&str>) -> State {
    State {
        format: STATE_FORMAT,
        current: version(current),
        previous: previous.map(version),
        proven: proven.map(version),
        attempts: 0,
        last_failure: None,
        rolled_back: None,
    }
}

/// An install in its own temporary folder, deleted at the end of the test.
pub struct TestInstall {
    root: PathBuf,
    layout: Layout,
}

impl TestInstall {
    pub fn new(versions: &[&str]) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wr-connect-keeper-test-{}-{number}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir(&root).unwrap();
        let layout = Layout::new(&root.join("programs"), &root.join("data"));
        fs::create_dir_all(layout.versions_folder()).unwrap();
        fs::create_dir_all(layout.logs_folder()).unwrap();
        let install = Self { root, layout };
        for version in versions {
            install.add(version, program(version).as_slice());
        }
        install
    }

    pub fn add(&self, text: &str, program: &[u8]) {
        fs::create_dir_all(self.version_folder(version(text))).unwrap();
        fs::write(self.host_exe(version(text)), program).unwrap();
        fs::write(self.host_hash(version(text)), sha256(program).unwrap()).unwrap();
    }

    pub fn damage(&self, text: &str) {
        fs::write(self.host_exe(version(text)), "damaged").unwrap();
    }

    pub fn saved(&self) -> State {
        serde_json::from_slice(&fs::read(self.state_file()).unwrap()).unwrap()
    }

    /// The names in the versions folder, sorted.
    pub fn folders(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.versions_folder())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Deref for TestInstall {
    type Target = Layout;

    fn deref(&self) -> &Layout {
        &self.layout
    }
}

impl Drop for TestInstall {
    fn drop(&mut self) {
        // A program that has just ended can stay locked for a moment.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.root).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

pub fn program(text: &str) -> Vec<u8> {
    format!("program {text}").into_bytes()
}

struct Keys {
    secret: minisign::SecretKey,
    main: String,
    backup: String,
}

static KEYS: LazyLock<Keys> = LazyLock::new(|| {
    let main =
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let backup =
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    Keys {
        secret: main.sk,
        main: main.pk.to_base64(),
        backup: backup.pk.to_base64(),
    }
});

/// The same checks as the real one, with keys made for this test run.
pub fn verify(manifest: &[u8], signature: &[u8]) -> Outcome<Release> {
    let keys = PublicKeys {
        main: &KEYS.main,
        backup: &KEYS.backup,
    };
    let manifest = verify_with_test_keys(manifest, signature, &keys)?;
    Ok(Release {
        version: manifest.version,
        package: manifest.package(HOST_PACKAGE)?.clone(),
    })
}

/// The published files. Any of them can be changed to something wrong.
#[derive(Default)]
pub struct Published {
    pub manifest: Vec<u8>,
    pub signature: Vec<u8>,
    pub package: Vec<u8>,
    /// Every download fails with this.
    pub down: Option<String>,
    pub downloads: Vec<Download>,
}

#[derive(Clone, Default)]
pub struct Server(pub Arc<Mutex<Published>>);

impl Server {
    pub fn publish(&self, text: &str, program: &[u8]) {
        let package = Package {
            file: "host-1.exe".into(),
            size: program.len() as u64,
            sha256: sha256(program).unwrap(),
        };
        let manifest = Manifest {
            format: MANIFEST_FORMAT,
            product: PRODUCT.into(),
            version: version(text),
            packages: [(HOST_PACKAGE.to_string(), package)].into(),
        };
        let manifest = manifest.to_bytes().unwrap();
        let signature = minisign::sign(None, &KEYS.secret, manifest.as_slice(), None, None)
            .unwrap()
            .into_string()
            .into_bytes();
        let mut published = self.0.lock().unwrap();
        published.manifest = manifest;
        published.signature = signature;
        published.package = program.into();
        published.down = None;
    }
}

impl Fetch for Server {
    fn fetch(&self, what: &Download, out: &mut dyn Write) -> Outcome<()> {
        let mut published = self.0.lock().unwrap();
        published.downloads.push(what.clone());
        if let Some(why) = &published.down {
            return Err(why.clone());
        }
        let bytes = match what {
            Download::Manifest => &published.manifest,
            Download::Signature => &published.signature,
            Download::Package { .. } => &published.package,
        };
        out.write_all(bytes).map_err(|e| e.to_string())
    }
}
