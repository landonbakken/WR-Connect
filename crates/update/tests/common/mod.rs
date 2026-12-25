// Each test file uses only some of these.
#![allow(dead_code)]

use std::fs;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use wr_connect_update::Version;
use wr_connect_update::installed::Problem;
use wr_connect_update::layout::Layout;
use wr_connect_update::manifest::sha256;
use wr_connect_update::state::{Loaded, STATE_FORMAT, State};

pub fn version(text: &str) -> Version {
    text.parse().unwrap()
}

/// A state as it is right after a start by scan, with no failures.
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
        let name = format!("wr-connect-update-test-{}-{number}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir(&root).unwrap();
        let layout = Layout::new(&root.join("programs"), &root.join("data"));
        fs::create_dir_all(layout.versions_folder()).unwrap();
        fs::create_dir_all(&layout.data_folder).unwrap();
        let install = Self { root, layout };
        for version in versions {
            install.add(version);
        }
        install
    }

    /// Writes a whole version folder.
    pub fn add(&self, text: &str) {
        let program = format!("program {text}");
        fs::create_dir_all(self.version_folder(version(text))).unwrap();
        fs::write(self.host_exe(version(text)), &program).unwrap();
        let hash = sha256(program.as_bytes()).unwrap();
        fs::write(self.host_hash(version(text)), hash).unwrap();
    }

    /// Changes a version's program so that it no longer matches its hash.
    pub fn damage(&self, text: &str) {
        fs::write(self.host_exe(version(text)), "damaged").unwrap();
    }

    pub fn write_state(&self, content: impl AsRef<[u8]>) {
        fs::write(self.state_file(), content).unwrap();
    }

    /// What the keeper does at service start, when nothing is locked.
    pub fn restart(&self) -> State {
        State::load(self).unwrap().state
    }

    /// The state after losing `state.json`, which is put back afterwards.
    pub fn rebuilt(&self) -> Result<Loaded, Problem> {
        let saved = fs::read(self.state_file()).ok();
        let _ = fs::remove_file(self.state_file());
        let result = State::load(self);
        if let Some(saved) = saved {
            self.write_state(saved);
        }
        result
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
        let _ = fs::remove_dir_all(&self.root);
    }
}
