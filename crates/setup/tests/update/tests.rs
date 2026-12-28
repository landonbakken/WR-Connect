use crate::played::{WITHIN, check, files, places, program};
use std::fs::{self, File};
use std::io::Write;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};
use wr_connect_keeper::update::{Download, Fetch, Release};
use wr_connect_setup::install::{By, current, install, new_file, refused, trial, tried};
use wr_connect_setup::starter::{BACK_STEPS, start};
use wr_connect_setup::update::{
    Found, Installed, LIMITS, Limits, Ready, Step, look, update, verified,
};
use wr_connect_setup::windows_parts::remove_entry;
use wr_connect_update::client::{MAX_CUT_OFF, MAX_TRIES, START_WITHIN, Trial};
use wr_connect_update::layout::{ClientLayout, GUEST_FILE};
use wr_connect_update::manifest::{CLIENT_PACKAGE, MANIFEST_FORMAT, Manifest, Package, sha256};
use wr_connect_update::source::CLIENT_SETUP_FILE;
use wr_connect_update::{Outcome, PRODUCT, Version};

const TESTS: [(&str, fn()); 19] = [
    ("the_guest_program_goes_along", the_guest_program_goes_along),
    ("one_power_cut_is_not_enough", one_power_cut_is_not_enough),
    (
        "a_setup_that_dies_is_left_out",
        a_setup_that_dies_is_left_out,
    ),
    ("a_setup_that_panics_goes_on", a_setup_that_panics_goes_on),
    ("the_trial_ends_after_looking", the_trial_ends_after_looking),
    ("an_update_goes_on_by_itself", an_update_goes_on_by_itself),
    ("a_broken_version_goes_back", a_broken_version_goes_back),
    ("any_failure_to_start_counts", any_failure_to_start_counts),
    (
        "closing_quickly_is_no_failure",
        closing_quickly_is_no_failure,
    ),
    ("a_power_cut_while_going_back", a_power_cut_while_going_back),
    ("a_power_cut_while_installing", a_power_cut_while_installing),
    ("a_failed_install_goes_on", a_failed_install_goes_on),
    ("bad_signatures", bad_signatures),
    ("bad_packages", bad_packages),
    ("only_newer_versions", only_newer_versions),
    ("a_silent_server", a_silent_server),
    ("writing_fails", writing_fails),
    (
        "the_program_cannot_be_changed",
        the_program_cannot_be_changed,
    ),
    ("only_one_installed_client", only_one_installed_client),
];

/// Runs those whose name has the word that was given, four at a time.
pub fn run() {
    let word = std::env::args().skip(1).find(|word| !word.starts_with('-'));
    let chosen = |name: &str| word.as_ref().is_none_or(|word| name.contains(word));
    let (next, failed) = (AtomicU32::new(0), AtomicU32::new(0));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some((name, test)) =
                    TESTS.get(next.fetch_add(1, Ordering::Relaxed) as usize)
                {
                    if !chosen(name) {
                        continue;
                    }
                    let good = std::panic::catch_unwind(test).is_ok();
                    println!("test {name} ... {}", if good { "ok" } else { "FAILED" });
                    failed.fetch_add(u32::from(!good), Ordering::Relaxed);
                }
            });
        }
    });
    if failed.into_inner() > 0 {
        std::process::exit(1);
    }
}

struct Keys {
    secret: minisign::SecretKey,
    main: String,
    backup: String,
}

static KEYS: LazyLock<Keys> = LazyLock::new(|| {
    let [main, backup] = [(); 2].map(|()| {
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap()
    });
    Keys {
        secret: main.sk,
        main: main.pk.to_base64(),
        backup: backup.pk.to_base64(),
    }
});

fn verify(manifest: &[u8], signature: &[u8]) -> Outcome<Release> {
    check(manifest, signature, &KEYS.main, &KEYS.backup)
}

fn version(number: u32) -> Version {
    format!("{number}.0.0").parse().unwrap()
}

fn signed(number: u32, program: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let package = Package {
        file: CLIENT_SETUP_FILE.into(),
        size: program.len() as u64,
        sha256: sha256(program).unwrap(),
    };
    let manifest = Manifest {
        format: MANIFEST_FORMAT,
        product: PRODUCT.into(),
        version: version(number),
        packages: [(CLIENT_PACKAGE.to_string(), package)].into(),
    };
    let manifest = manifest.to_bytes().unwrap();
    let signature = minisign::sign(None, &KEYS.secret, &manifest[..], None, None).unwrap();
    (manifest, signature.into_string().into_bytes())
}

/// Deleted at the end of the test.
struct Pc {
    root: PathBuf,
    layout: ClientLayout,
}

impl Deref for Pc {
    type Target = ClientLayout;

    fn deref(&self) -> &ClientLayout {
        &self.layout
    }
}

impl Pc {
    /// With version 1 installed, which works.
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wr-connect-client-update-{}-{number}", std::process::id());
        let root = std::env::temp_dir().join(name);
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("menu")).unwrap();
        fs::write(
            root.join("keys.txt"),
            format!("{}\n{}", KEYS.main, KEYS.backup),
        )
        .unwrap();
        let layout = places(&root).layout;
        let pc = Self { root, layout };
        pc.install(1, "good");
        pc
    }

    fn mode(&self, number: u32, mode: &str) {
        let file = format!("mode-{}.txt", version(number));
        fs::write(self.root.join(file), mode).unwrap();
    }

    fn install(&self, number: u32, mode: &str) {
        self.mode(number, mode);
        let (places, version) = (places(&self.root), version(number));
        install(&places, version, &files(&self.root, version), By::Update).unwrap();
    }

    fn publish(&self, number: u32, mode: &str) {
        self.mode(number, mode);
        let program = [program(), version(number).to_string().into_bytes()].concat();
        let (manifest, signature) = signed(number, &program);
        let folder = self.root.join("server");
        fs::create_dir_all(&folder).unwrap();
        for (name, bytes) in [
            ("manifest", manifest),
            ("signature", signature),
            ("package", program),
        ] {
            fs::write(folder.join(name), bytes).unwrap();
        }
    }

    /// As from the shortcut.
    fn click(&self, words: &[&str]) {
        let _ = fs::remove_file(self.root.join("log.txt"));
        let status = Command::new(self.starter_exe()).args(words).status();
        assert!(status.unwrap().success(), "{:?}", self.log());
    }

    /// The starter in this program.
    fn start(&self) -> (Outcome<()>, Vec<String>) {
        let _ = fs::remove_file(self.root.join("log.txt"));
        let told = Mutex::new(Vec::new());
        let done = start(self, &["my-pc".into()], WITHIN, |text| {
            told.lock().unwrap().push(text.into());
        });
        (done, told.into_inner().unwrap())
    }

    fn log(&self) -> Vec<String> {
        let text = fs::read_to_string(self.root.join("log.txt")).unwrap_or_default();
        text.lines().map(Into::into).collect()
    }

    fn wait_for(&self, line: &str) -> Vec<String> {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let log = self.log();
            if log.iter().any(|logged| logged == line) {
                return log;
            }
            assert!(Instant::now() < end, "no {line:?} in {log:?}");
            sleep(Duration::from_millis(50));
        }
    }

    fn wait_until(&self, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < end, "{:?}", self.log());
            sleep(Duration::from_millis(50));
        }
    }

    /// Until neither the setup program nor a client runs. Windows lets nobody write to those.
    fn wait_until_closed(&self) {
        let programs = [self.update_exe(), self.client_exe(version(1))];
        self.wait_until(|| {
            let mut programs = programs.iter().filter(|exe| exe.exists());
            programs.all(|exe| File::options().write(true).open(exe).is_ok())
        });
    }

    fn installed(&self, number: u32) -> Installed {
        let exe = self.client_exe(version(number));
        Installed::at(self.layout.clone(), version(number), &exe).unwrap()
    }

    /// Looks for an update from version 1.
    fn look(&self, server: &Arc<Server>, limits: &Limits) -> Outcome<Found> {
        let fetch: Arc<dyn Fetch> = server.clone();
        look(&self.installed(1), &fetch, verify, limits, &|_| {})
    }

    /// Nothing changed, and nothing of the download is left.
    fn unchanged(&self) {
        assert_eq!(current(self), Some(version(1)));
        assert!(!self.update_folder().exists());
        assert!(!self.client_exe(version(2)).exists());
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = remove_entry(&places(&self.root).entry);
        // A program that has just ended can stay locked for a moment.
        for _ in 0..100 {
            if fs::remove_dir_all(&self.root).is_ok() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
    }
}

type Act = fn(&Path);

/// Gives out files from memory, and can go wrong.
struct Server {
    manifest: Vec<u8>,
    signature: Vec<u8>,
    package: Vec<u8>,
    /// The package's download fails at the end.
    fails: bool,
    /// Does not answer this one, for a while.
    silent: Option<Download>,
    /// Done halfway through the package, with the folder that it is saved in.
    halfway: Option<(Act, PathBuf)>,
    packages: AtomicU32,
}

impl Server {
    fn new(number: u32) -> Self {
        let package: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
        let (manifest, signature) = signed(number, &package);
        Self {
            manifest,
            signature,
            package,
            fails: false,
            silent: None,
            halfway: None,
            packages: AtomicU32::new(0),
        }
    }

    fn with(number: u32, change: impl FnOnce(&mut Self)) -> Arc<Self> {
        let mut server = Self::new(number);
        change(&mut server);
        Arc::new(server)
    }

    fn package(&self) -> Download {
        Download::Package {
            version: version(2),
            file: CLIENT_SETUP_FILE.into(),
        }
    }

    fn packages(&self) -> u32 {
        self.packages.load(Ordering::Relaxed)
    }
}

impl Fetch for Server {
    fn fetch(&self, what: &Download, out: &mut dyn Write) -> Outcome<()> {
        let write = |out: &mut dyn Write, bytes: &[u8]| {
            let mut parts = bytes.chunks(10_000);
            parts
                .try_for_each(|part| out.write_all(part))
                .map_err(|e| e.to_string())
        };
        let bytes = match what {
            Download::Manifest => &self.manifest,
            Download::Signature => &self.signature,
            Download::Package { .. } => {
                self.packages.fetch_add(1, Ordering::Relaxed);
                &self.package
            }
        };
        let (first, rest) = bytes.split_at(bytes.len() / 2);
        write(out, first)?;
        if self.silent.as_ref() == Some(what) {
            sleep(Duration::from_secs(5));
        }
        if matches!(what, Download::Package { .. }) {
            if let Some((act, folder)) = &self.halfway {
                act(folder);
            }
            if self.fails {
                return Err("The connection was lost.".into());
            }
        }
        write(out, rest)
    }
}

const QUICK: Limits = Limits {
    answer: Duration::from_millis(500),
    silence: Duration::from_millis(500),
};

fn failed(found: Outcome<Found>) -> String {
    match found {
        Err(why) => why,
        Ok(_) => panic!("it did not fail"),
    }
}

fn ready(found: Outcome<Found>) -> Ready {
    match found {
        Ok(Found::Ready(ready)) => ready,
        Ok(_) => panic!("nothing found"),
        Err(why) => panic!("{why}"),
    }
}

fn an_update_goes_on_by_itself() {
    let pc = Pc::new();
    pc.publish(2, "good");
    pc.click(&["my-pc", "--key", "my key.txt"]);
    let log = pc.wait_for("works 2.0.0 --updated my-pc --key my key.txt");
    let expected = [
        "start 1.0.0 my-pc --key my key.txt",
        "works 1.0.0 my-pc --key my key.txt",
        "start 2.0.0 --updated my-pc --key my key.txt",
        "works 2.0.0 --updated my-pc --key my key.txt",
    ];
    assert_eq!(log, expected);
    assert_eq!(current(&pc), Some(version(2)));
    assert!(trial(&pc).is_none() && refused(&pc).is_none());
    assert!(pc.client_exe(version(1)).exists());
    assert!(!pc.update_folder().exists());

    // The next start finds nothing newer.
    pc.click(&[]);
    pc.wait_for("nothing newer");
}

/// To a version with it, back from one without it, and on to one without it.
fn the_guest_program_goes_along() {
    let pc = Pc::new();
    let guest = |number| fs::read(pc.version_folder(version(number)).join(GUEST_FILE)).ok();
    pc.publish(2, "good");
    pc.click(&["my-pc"]);
    pc.wait_for("works 2.0.0 --updated my-pc");
    assert_eq!(guest(1), None);
    assert_eq!(guest(2).unwrap(), b"guest 2.0.0");

    pc.publish(3, "crash");
    pc.click(&["my-pc"]);
    pc.wait_for("works 2.0.0 --updated my-pc");
    assert_eq!(current(&pc), Some(version(2)));
    assert_eq!(guest(2).unwrap(), b"guest 2.0.0");

    pc.publish(5, "good");
    pc.click(&["my-pc"]);
    pc.wait_for("works 5.0.0 --updated my-pc");
    assert_eq!(guest(5), None);
    // The next one deletes the version with it as a whole.
    pc.publish(7, "good");
    pc.click(&["my-pc"]);
    pc.wait_for("works 7.0.0 --updated my-pc");
    assert!(!pc.version_folder(version(2)).exists());
}

fn a_broken_version_goes_back() {
    let pc = Pc::new();
    pc.publish(2, "crash");
    pc.click(&["my-pc"]);
    let log = pc.wait_for("works 1.0.0 --updated my-pc");
    let tries = log.iter().filter(|line| line.starts_with("start 2.0.0"));
    assert_eq!(tries.count() as u32, MAX_TRIES);
    let told: Vec<_> = log.iter().filter(|line| line.starts_with("told")).collect();
    assert_eq!(told.len(), 1);
    assert!(told[0].contains("2.0.0 does not start") && told[0].contains("1.0.0 is used again"));
    assert_eq!(current(&pc), Some(version(1)));
    assert_eq!(refused(&pc), Some(version(2)));

    // It is not installed again, but the one after it is.
    pc.click(&["my-pc"]);
    pc.wait_for("nothing newer");
    pc.publish(3, "good");
    pc.click(&["my-pc"]);
    pc.wait_for("works 3.0.0 --updated my-pc");
    assert_eq!(current(&pc), Some(version(3)));
}

/// Each time no client comes back, so this must end.
fn a_setup_that_dies_is_left_out() {
    let pc = Pc::new();
    pc.publish(2, "good");
    let dies = pc.root.join("setup-dies");
    fs::write(&dies, "").unwrap();
    for times in 1..=MAX_CUT_OFF {
        pc.click(&["my-pc"]);
        pc.wait_until(|| tried(&pc).is_some_and(|tried| tried.times == times));
        pc.wait_until_closed();
    }
    // From now on it says so, and the client goes on.
    pc.click(&["my-pc"]);
    pc.wait_until(|| pc.log().iter().any(|line| line.starts_with("error")));
    let log = pc.log();
    assert!(log[2].contains("2.0.0 was cut off 2 times"), "{log:?}");
    pc.wait_until_closed();

    // The one after it is tried again, and the file goes.
    fs::remove_file(&dies).unwrap();
    pc.publish(3, "good");
    pc.click(&["my-pc"]);
    pc.wait_for("works 3.0.0 --updated my-pc");
    assert!(tried(&pc).is_none());
}

fn one_power_cut_is_not_enough() {
    let pc = Pc::new();
    fs::write(pc.tried_file(), "2.0.0 1").unwrap();
    pc.publish(2, "good");
    // An install that only fails leaves no file either.
    let blocked = pc.new_version_folder(version(2));
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("not ours.txt"), "").unwrap();
    pc.click(&["my-pc"]);
    pc.wait_for("works 1.0.0 --updated my-pc");
    assert!(tried(&pc).is_none());
    fs::remove_file(blocked.join("not ours.txt")).unwrap();
    pc.click(&["my-pc"]);
    pc.wait_for("works 2.0.0 --updated my-pc");
}

fn a_setup_that_panics_goes_on() {
    let pc = Pc::new();
    fs::write(pc.tried_file(), "2.0.0 1").unwrap();
    let told = Mutex::new(Vec::new());
    let words = ["--updated".into(), "my-pc".into()];
    let tell = |text: &str| told.lock().unwrap().push(text.to_owned());
    update(&pc, &words, || panic!("made up, not a failed test"), tell).unwrap();
    pc.wait_for("works 1.0.0 --updated my-pc");
    assert!(told.into_inner().unwrap()[0].contains("did not work"));
    assert!(tried(&pc).is_none());
}

/// A version that crashes while it looks for an update could never be replaced by one.
fn the_trial_ends_after_looking() {
    let pc = Pc::new();
    pc.publish(2, "crash looking");
    pc.click(&["my-pc"]);
    let log = pc.wait_for("works 1.0.0 --updated my-pc");
    let tries = log.iter().filter(|line| line.starts_with("start 2.0.0"));
    assert_eq!(tries.count() as u32, MAX_TRIES);
    assert_eq!(refused(&pc), Some(version(2)));

    // Closed meanwhile is no failure, and it is still on trial.
    let pc = Pc::new();
    pc.install(2, "closed looking");
    for _ in 0..=MAX_TRIES {
        assert_eq!(pc.start(), (Ok(()), vec![]));
    }
    assert_eq!(trial(&pc).unwrap().tries, 0);

    // It ends without an answer too, and before a download, which the starter does not wait for.
    let pc = Pc::new();
    let limits = Limits {
        silence: Duration::from_secs(8),
        ..QUICK
    };
    for silent in [Download::Manifest, Server::new(2).package()] {
        fs::write(pc.trial_file(), "1.0.0 0.0.0 1").unwrap();
        let server: Arc<dyn Fetch> = Server::with(2, |server| server.silent = Some(silent));
        let installed = pc.installed(1);
        let start = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| look(&installed, &server, verify, &limits, &|_| {}).map(drop));
            pc.wait_until(|| !installed.on_trial());
            assert!(start.elapsed() < Duration::from_secs(3));
        });
    }
}

fn any_failure_to_start_counts() {
    assert_eq!(START_WITHIN, Duration::from_secs(60));
    for mode in ["garbage", "hang"] {
        let pc = Pc::new();
        pc.install(2, mode);
        let (done, told) = pc.start();
        assert_eq!((done, told.len()), (Ok(()), 1), "{mode}");
        pc.wait_for("works 1.0.0 my-pc");
        assert_eq!(refused(&pc), Some(version(2)));
    }
    // Without the old version there is nothing to go back to.
    let pc = Pc::new();
    pc.install(2, "crash");
    fs::remove_file(pc.client_exe(version(1))).unwrap();
    assert_eq!(pc.start(), (Ok(()), vec![]));
    pc.wait_for("start 2.0.0 my-pc");
    assert_eq!(current(&pc), Some(version(2)));
}

fn closing_quickly_is_no_failure() {
    let pc = Pc::new();
    pc.install(2, "closed");
    for _ in 0..=MAX_TRIES {
        assert_eq!(pc.start(), (Ok(()), vec![]));
        assert_eq!(pc.log(), ["start 2.0.0 my-pc"]);
    }
    assert_eq!(current(&pc), Some(version(2)));
    assert_eq!(trial(&pc).unwrap().tries, 0);
}

fn a_power_cut_while_going_back() {
    for done in 0..=BACK_STEPS.len() {
        let pc = Pc::new();
        pc.install(2, "crash");
        // The computer stopped at each start, so nobody saw it fail.
        let trial = Trial {
            tries: MAX_TRIES,
            ..trial(&pc).unwrap()
        };
        fs::write(pc.trial_file(), trial.to_string()).unwrap();
        for step in &BACK_STEPS[..done] {
            step(&pc, &trial).unwrap();
        }
        let (result, told) = pc.start();
        assert_eq!(result, Ok(()));
        // Once the old one is current, there is nothing more to say.
        assert_eq!(told.len(), usize::from(done < 2), "after {done} steps");
        pc.wait_for("works 1.0.0 my-pc");
        assert_eq!(current(&pc), Some(version(1)));
        assert_eq!(refused(&pc), Some(version(2)));
        // Also a trial that stayed does not matter to the next one.
        pc.install(3, "good");
        assert_eq!(pc.start(), (Ok(()), vec![]));
        pc.wait_for("works 3.0.0 my-pc");
    }
}

fn a_power_cut_while_installing() {
    let pc = Pc::new();
    pc.install(2, "good");
    // Before `current.txt` was replaced.
    fs::write(pc.current_file(), "1.0.0").unwrap();
    assert_eq!(pc.start(), (Ok(()), vec![]));
    pc.wait_for("works 1.0.0 my-pc");
    // Before that, in the folder that is written first.
    fs::rename(
        pc.version_folder(version(2)),
        pc.new_version_folder(version(2)),
    )
    .unwrap();
    fs::remove_file(pc.trial_file()).unwrap();
    assert_eq!(pc.start(), (Ok(()), vec![]));
    pc.wait_for("works 1.0.0 my-pc");
    // While the setup program was downloaded, or before it was started.
    fs::create_dir(pc.update_folder()).unwrap();
    fs::write(pc.update_exe(), "half").unwrap();
    fs::write(new_file(&pc.update_exe()), "half").unwrap();
    let ready = ready(pc.look(&Server::with(2, |_| {}), &LIMITS));
    drop(ready);
    pc.install(2, "good");
    assert_eq!(pc.start(), (Ok(()), vec![]));
    pc.wait_for("works 2.0.0 my-pc");
    assert!(!pc.update_folder().exists());
}

/// The new version cannot be written, so the old one goes on to the host.
fn a_failed_install_goes_on() {
    let pc = Pc::new();
    let blocked = pc.new_version_folder(version(2));
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("not ours.txt"), "").unwrap();
    pc.publish(2, "good");
    pc.click(&["my-pc"]);
    let log = pc.wait_for("works 1.0.0 --updated my-pc");
    let told = log.iter().find(|line| line.starts_with("told")).unwrap();
    assert!(told.contains("The update did not work"), "{told}");
    pc.unchanged();
}

fn bad_signatures() {
    let pc = Pc::new();
    let other = Server::new(3);
    let servers = [
        Server::with(2, |server| server.signature = other.signature.clone()),
        Server::with(2, |server| server.manifest[20] ^= 1),
        Server::with(2, |server| server.signature = b"nothing".to_vec()),
    ];
    for server in servers {
        failed(pc.look(&server, &LIMITS));
        assert_eq!(server.packages(), 0);
        pc.unchanged();
    }
    // Test keys are not the real ones.
    assert!(verified(&other.manifest, &other.signature).is_err());
}

fn bad_packages() {
    let pc = Pc::new();
    type Change = fn(&mut Server);
    let changes: [(&str, Change); 4] = [
        ("SHA-256", |server| server.package[200_000] ^= 1),
        ("larger", |server| server.package.push(0)),
        ("incomplete", |server| server.package.truncate(200_000)),
        ("lost", |server| server.fails = true),
    ];
    for (word, change) in changes {
        let server = Server::with(2, change);
        let why = failed(pc.look(&server, &LIMITS));
        assert!(why.contains(word), "{why}");
        assert_eq!(server.packages(), 1);
        pc.unchanged();
    }
}

fn only_newer_versions() {
    let pc = Pc::new();
    let nothing = |number| {
        let server = Server::with(number, |_| {});
        let found = pc.look(&server, &LIMITS);
        assert!(matches!(found, Ok(Found::Nothing)), "{number}");
        assert_eq!(server.packages(), 0);
        pc.unchanged();
    };
    nothing(0);
    nothing(1);
    fs::write(pc.refused_file(), "3.0.0").unwrap();
    nothing(2);
    nothing(3);

    let server: Arc<dyn Fetch> = Server::with(4, |_| {});
    let steps = Mutex::new(Vec::new());
    let show = |step| steps.lock().unwrap().push(step);
    ready(look(&pc.installed(1), &server, verify, &LIMITS, &show));
    let steps = steps.into_inner().unwrap();
    let at = |percent| Step::Downloading {
        version: version(4),
        percent,
    };
    assert_eq!(steps[..2], [Step::Checking, at(0)]);
    assert_eq!(steps.last(), Some(&at(100)));
}

fn a_silent_server() {
    assert_eq!(LIMITS.answer, Duration::from_secs(5));
    let pc = Pc::new();
    for silent in [Download::Manifest, Download::Signature] {
        let server = Server::with(2, |server| server.silent = Some(silent));
        let start = Instant::now();
        let found = pc.look(&server, &QUICK);
        assert!(matches!(found, Ok(Found::NoAnswer(_))));
        assert!(start.elapsed() < Duration::from_secs(3));
        pc.unchanged();
    }
    // Later it is a failed download, which the user is told about.
    let server = Server::with(2, |server| server.silent = Some(server.package()));
    let why = failed(pc.look(&server, &QUICK));
    assert!(why.contains("did not answer"), "{why}");
    pc.unchanged();
}

fn writing_fails() {
    // Windows refuses to write to a file that another program has locked.
    let lock: Act = |folder| {
        let file = File::open(new_file(&folder.join(CLIENT_SETUP_FILE))).unwrap();
        file.lock().unwrap();
        sleep(Duration::from_millis(500));
        // Closed on another thread, after the download has given up.
        std::thread::spawn(move || {
            sleep(Duration::from_millis(500));
            drop(file);
        });
    };
    let pc = Pc::new();
    let server = Server::with(2, |server| {
        server.halfway = Some((lock, pc.update_folder()));
    });
    let why = failed(pc.look(&server, &LIMITS));
    assert!(why.contains("could not be saved"), "{why}");
    // What is left does no harm, and the next try works.
    ready(pc.look(&Server::with(2, |_| {}), &LIMITS));

    // Something of another program is in the way, and is kept.
    let pc = Pc::new();
    fs::create_dir(pc.update_folder()).unwrap();
    let theirs = pc.update_folder().join("not ours.txt");
    fs::write(&theirs, "").unwrap();
    failed(pc.look(&Server::with(2, |_| {}), &LIMITS));
    assert!(theirs.exists());
}

fn the_program_cannot_be_changed() {
    let pc = Pc::new();
    let server = Server::with(2, |_| {});
    let ready = ready(pc.look(&server, &LIMITS));
    let exe = pc.update_exe();
    assert_eq!(fs::read(&exe).unwrap(), server.package);
    assert!(File::options().write(true).open(&exe).is_err());
    assert!(fs::remove_file(&exe).is_err());
    assert!(fs::rename(&exe, pc.root.join("away.exe")).is_err());
    fs::write(pc.root.join("other.exe"), "other").unwrap();
    assert!(fs::rename(pc.root.join("other.exe"), &exe).is_err());
    // Nothing lies beside it.
    assert_eq!(fs::read_dir(pc.update_folder()).unwrap().count(), 1);
    // This one is not a program, so it does not start.
    assert!(ready.start(&[]).is_err());
}

fn only_one_installed_client() {
    let pc = Pc::new();
    // One in a build folder, and one that is not the current version.
    let copy = pc.root.join("wr-connect-client.exe");
    fs::write(&copy, "").unwrap();
    assert!(Installed::at(pc.layout.clone(), version(1), &copy).is_none());
    let exe = pc.client_exe(version(1));
    assert!(Installed::at(pc.layout.clone(), version(2), &exe).is_none());

    // Another one may have a session.
    let server = Server::with(2, |_| {});
    let other = pc.installed(1);
    let found = pc.look(&server, &LIMITS);
    assert!(matches!(found, Ok(Found::Nothing)));
    pc.unchanged();
    drop(other);
    ready(pc.look(&server, &LIMITS));
}
