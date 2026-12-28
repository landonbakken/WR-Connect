//! The `check` and `publish` commands.

use crate::programs::{self, Private, SYSTEM32_AND_OWN_FOLDER, SYSTEM32_ONLY};
use crate::{Cmd, Output, World, keys};
use crate::{client, notices};
use minisign::{PublicKey, SecretKey};
use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wr_connect_setup::package::{File, pack, unpack};
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::layout::{CLIENT_FILE, GUEST_FILE, STARTER_FILE};
use wr_connect_update::manifest::{
    CLIENT_PACKAGE, HOST_PACKAGE, MANIFEST_FORMAT, Manifest, Package, sha256, verify_package,
    verify_with_test_keys,
};
use wr_connect_update::source::{
    CLIENT_SETUP_FILE, HOST_FILE, MANIFEST_FILE, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES,
    MAX_SIGNATURE_BYTES, NOTICES_FILE, SIGNATURE_FILE, UPDATE_REPO, latest_url, package_url,
    release_tag,
};
use wr_connect_update::{Outcome, PRODUCT, Version};

const TARGET: &str = "x86_64-pc-windows-msvc";
/// Tries of the public download, and the pause between them: 5 minutes in all, plus the time
/// the downloads take.
const DOWNLOAD_TRIES: u32 = 21;
const DOWNLOAD_PAUSE: Duration = Duration::from_secs(15);
/// The most new commits that are listed before a release.
const LISTED_COMMITS: usize = 50;
pub const VERIFY_COMMAND: &str = "cargo run -p wr-connect-release -- verify";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Everything except signing and uploading.
    Check,
    Publish,
}

pub struct Config<'a> {
    pub repo: PathBuf,
    /// Always `PUBLIC_KEYS`, except in tests.
    pub keys: PublicKeys<'a>,
    pub version: Version,
    /// The private key to sign with.
    pub key_file: PathBuf,
    pub cargo: String,
    pub user_folder: String,
    pub cargo_home: String,
    pub user_name: String,
}

struct Run<'a, W: World> {
    world: &'a mut W,
    config: &'a Config<'a>,
    step: u32,
    steps: u32,
}

/// What is ready to publish.
struct Ready {
    commit: String,
    manifest: Vec<u8>,
    signature: Vec<u8>,
    host: Package,
    client: Package,
    /// Every file of the release, with its size.
    files: Vec<(PathBuf, u64)>,
}

/// What was built, before it is checked.
struct Built {
    proof: PathBuf,
    keeper: PathBuf,
    host: PathBuf,
    /// The client's setup program.
    setup: PathBuf,
    /// What it installs, and the same packed.
    files: Vec<File>,
    package: Vec<u8>,
    notices: Vec<u8>,
}

/// The guest program, and the licences of what is in it.
struct Guest {
    program: Vec<u8>,
    licenses: String,
}

/// Why a public download did not pass.
enum Bad {
    /// The files of this version were downloaded, and they are wrong.
    Wrong(String),
    /// Nothing is known to be wrong: GitHub was not reached, or does not show the version yet.
    NotYet(String),
}

/// The `verify` command: downloads the version in Cargo.toml as anyone would, and checks it.
/// Changes nothing on GitHub.
pub fn verify_public(world: &mut impl World, config: &Config) -> Outcome<()> {
    let version = config.version;
    config.keys.check()?;
    let mut run = Run {
        world,
        config,
        step: 0,
        steps: 1,
    };
    run.step(&format!(
        "Downloading {version} as anyone would, and checking it"
    ));
    match run.check_files(None).and_then(|()| run.check_latest()) {
        Ok(()) => {
            run.world.say(&format!(
                "\n{PRODUCT} {version} is published, and its public download is correct."
            ));
            Ok(())
        }
        Err(Bad::NotYet(why)) => Err(format!(
            "{why}\n{PRODUCT} {version} could not be checked. That does not mean it is wrong. Try \
             again later."
        )),
        Err(Bad::Wrong(why)) => Err(format!(
            "{why}\nThe public download of {PRODUCT} {version} IS WRONG. Remove it now:\n  {}\n{}",
            delete_release(&release_tag(version)),
            next_version(version)
        )),
    }
}

pub fn release(world: &mut impl World, config: &Config, mode: Mode) -> Outcome<()> {
    let steps = if mode == Mode::Check { 9 } else { 14 };
    let mut run = Run {
        world,
        config,
        step: 0,
        steps,
    };
    let nothing = |why: String| format!("{why}\nNothing was published.");
    let Some(ready) = run.prepare(mode).map_err(nothing)? else {
        run.world.say(
            "\nEverything a release needs is in order. Nothing was signed, uploaded or published.",
        );
        return Ok(());
    };
    run.confirm(&ready).map_err(nothing)?;
    run.ship(&ready)
}

impl<W: World> Run<'_, W> {
    fn step(&mut self, name: &str) {
        self.step += 1;
        let text = format!("\nStep {} of {}: {name}", self.step, self.steps);
        self.world.say(&text);
    }

    /// Runs a program in the repo's terms. A failure carries what the program said.
    fn run(&mut self, cmd: Cmd) -> Outcome<Output> {
        let output = self.world.run(&cmd)?;
        if !output.ok {
            let words: Vec<_> = cmd.args.iter().take(3).map(String::as_str).collect();
            let name = Path::new(&cmd.program)
                .file_stem()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            return Err(format!(
                "\"{name} {}\" failed.\n{}",
                words.join(" "),
                output.stderr.trim()
            ));
        }
        Ok(output)
    }

    fn git(&mut self, args: &[&str]) -> Outcome<String> {
        let repo = self.config.repo.display().to_string();
        let mut all = vec!["-C", repo.as_str()];
        all.extend(args);
        let output = self.run(Cmd::new("git", &all))?;
        Ok(output.stdout.trim().to_string())
    }

    fn gh(&mut self, args: &[&str]) -> Outcome<String> {
        let mut all = args.to_vec();
        all.extend(["--repo", UPDATE_REPO]);
        Ok(self.run(Cmd::new("gh", &all))?.stdout)
    }

    /// The object a ref on GitHub points to, if the ref exists.
    fn remote_ref(&mut self, name: &str) -> Outcome<Option<String>> {
        let listed = self.git(&["ls-remote", "origin", name])?;
        Ok(listed.lines().find_map(|line| {
            let (object, found) = line.split_once('\t')?;
            (found == name).then(|| object.to_string())
        }))
    }

    /// Every step before anything leaves this computer. `None` when only checking.
    fn prepare(&mut self, mode: Mode) -> Outcome<Option<Ready>> {
        self.step("Checking that git, gh and cargo are here, and gh is signed in");
        self.tools()?;
        self.step("Checking the source: all committed, on main, same as GitHub");
        let commit = self.source()?;
        // Here too, because the client is built only after the long tests.
        client::libraries(&self.config.repo)?;
        client::check_go(&self.config.repo)?;
        self.step("Checking that this version is new");
        let released = self.version_is_new()?;
        self.new_commits(released)?;
        self.step("Checking the signing keys");
        let config = self.config;
        config.keys.check()?;
        keys::refuse_test_keys(&config.keys)?;
        if mode == Mode::Publish {
            // Finds a wrong key or passphrase before the long build. The key itself is dropped
            // at once, so it is not in memory while other programs are built and run.
            keys::open_signing_key(self.world, &config.key_file, &config.keys)?;
            self.world
                .say("The key and passphrase are right. You will type it once more, to sign.");
        }
        self.step(
            "Testing and building the guest program (the first time, this downloads its parts)",
        );
        let guest = self.guest()?;
        self.step("Formatting, lint and tests (this takes a while)");
        self.tests()?;
        self.step("Building the proof, the keeper, the host and the client");
        let built = self.build(guest)?;
        self.step("Checking the built programs");
        self.programs(&built)?;
        self.client(&built)?;
        self.step(match mode {
            Mode::Check => "Writing the release manifest (not signed)",
            Mode::Publish => "Writing and signing the release manifest, then verifying it",
        });
        let (host_program, setup_program) = (read(&built.host)?, read(&built.setup)?);
        let host = package(HOST_FILE, &host_program)?;
        let client = package(CLIENT_SETUP_FILE, &setup_program)?;
        let manifest = Manifest {
            format: MANIFEST_FORMAT,
            product: PRODUCT.into(),
            version: config.version,
            packages: [
                (HOST_PACKAGE.to_string(), host.clone()),
                (CLIENT_PACKAGE.to_string(), client.clone()),
            ]
            .into(),
        }
        .to_bytes()?;
        if mode == Mode::Check {
            return Ok(None);
        }
        let (secret, public) = keys::open_signing_key(self.world, &config.key_file, &config.keys)?;
        let signature = self.sign(&manifest, &secret, &public)?;
        drop(secret);
        let folder = config.repo.join("target/publish/release-files");
        fs::create_dir_all(&folder)
            .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
        let mut files = Vec::new();
        for (name, bytes) in [
            (MANIFEST_FILE, &manifest),
            (SIGNATURE_FILE, &signature),
            (HOST_FILE, &host_program),
            (CLIENT_SETUP_FILE, &setup_program),
            (NOTICES_FILE, &built.notices),
        ] {
            let file = folder.join(name);
            write(&file, bytes)?;
            files.push((file, bytes.len() as u64));
        }
        // Verified as saved, by the code the keeper uses.
        let saved = |name: &str| read(&folder.join(name));
        let verified = verify(
            &config.keys,
            config.version,
            &saved(MANIFEST_FILE)?,
            &saved(SIGNATURE_FILE)?,
        )?;
        for (name, file) in [
            (HOST_PACKAGE, HOST_FILE),
            (CLIENT_PACKAGE, CLIENT_SETUP_FILE),
        ] {
            verify_package(verified.package(name)?, saved(file)?.as_slice())?;
        }
        Ok(Some(Ready {
            commit,
            manifest,
            signature,
            host,
            client,
            files,
        }))
    }

    fn tools(&mut self) -> Outcome<()> {
        let cargo = self.config.cargo.clone();
        for (program, name) in [("git", "Git"), ("gh", "GitHub CLI (gh)"), (&cargo, "Cargo")] {
            self.run(Cmd::new(program, &["--version"]))
                .map_err(|why| format!("{name} is needed and did not run. {why}"))?;
        }
        self.run(Cmd::new(curl(), &["--version"]))?;
        // The output is not shown, though gh hides the token in it.
        if !self
            .world
            .run(&Cmd::new(
                "gh",
                &["auth", "status", "--hostname", "github.com"],
            ))?
            .ok
        {
            return Err("gh is not signed in to GitHub. Run: gh auth login".into());
        }
        Ok(())
    }

    fn source(&mut self) -> Outcome<String> {
        let changes = self.git(&["status", "--porcelain", "--untracked-files=all"])?;
        if !changes.is_empty() {
            return Err(format!(
                "There are changes that are not committed:\n{changes}"
            ));
        }
        let branch = self.git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        if branch != "main" {
            return Err(format!("Releases are made from main, not from {branch}."));
        }
        let url = self.git(&["remote", "get-url", "origin"])?;
        if !is_update_repo(&url) {
            return Err(format!(
                "The \"origin\" remote is {url}, not github.com/{UPDATE_REPO}, where programs \
                 look for updates."
            ));
        }
        let commit = self.git(&["rev-parse", "HEAD"])?;
        if self.remote_ref("refs/heads/main")? != Some(commit.clone()) {
            return Err("main here and main on GitHub differ. Push or pull first.".into());
        }
        Ok(commit)
    }

    /// Also returns what each published release was tagged on, as GitHub has it.
    fn version_is_new(&mut self) -> Outcome<BTreeMap<Version, String>> {
        let version = self.config.version;
        let tag = release_tag(version);
        let listed = self.gh(&[
            "release",
            "list",
            "--limit",
            "200",
            "--json",
            "tagName,isDraft",
        ])?;
        let listed: Vec<serde_json::Value> = serde_json::from_str(&listed)
            .map_err(|_| "Could not understand gh's list of releases.")?;
        let mut used = Vec::new();
        for release in &listed {
            let name = release["tagName"].as_str().unwrap_or("");
            if name == tag && release["isDraft"].as_bool().unwrap_or(false) {
                return Err(format!(
                    "A draft of {tag} is left over from an earlier try. Delete it with:\n  {}\n{}",
                    delete_release(&tag),
                    next_version(version)
                ));
            }
            used.push(name.to_string());
        }
        // A tag without a release is from a try that failed, or a release that was taken back.
        // A host may have that version, and would ignore other contents with the same number.
        let local = self.git(&["tag", "--list"])?;
        used.extend(local.lines().map(str::to_string));
        let remote = self.git(&["ls-remote", "--tags", "origin"])?;
        let mut released = BTreeMap::new();
        for line in remote.lines() {
            let Some((object, name)) = line.split_once("\trefs/tags/") else {
                continue;
            };
            let name = name.trim_end_matches("^{}");
            used.push(name.to_string());
            // Not a tag left over from a failed try.
            let published = listed
                .iter()
                .any(|release| release["tagName"] == name && release["isDraft"] == false);
            let version = name
                .strip_prefix('v')
                .and_then(|v| v.parse::<Version>().ok());
            if let Some(version) = version.filter(|_| published) {
                released.insert(version, object.to_string());
            }
        }
        let newest = used
            .iter()
            .filter_map(|name| name.strip_prefix('v')?.parse::<Version>().ok())
            .max();
        if let Some(newest) = newest.filter(|newest| *newest >= version) {
            let why = if newest == version {
                format!("Version {version} was already released or tried.")
            } else {
                format!("Version {version} is not newer than {newest}, which was already used.")
            };
            return Err(format!("{why}\n{}", next_version(version)));
        }
        let visibility = self.run(Cmd::new(
            "gh",
            &["repo", "view", UPDATE_REPO, "--json", "visibility"],
        ))?;
        if !visibility.stdout.contains("\"PUBLIC\"") {
            return Err(format!(
                "github.com/{UPDATE_REPO} is not public, so programs could not download updates."
            ));
        }
        Ok(released)
    }

    /// Lists what this release adds, so that the owner sees a commit that is not theirs.
    fn new_commits(&mut self, released: BTreeMap<Version, String>) -> Outcome<()> {
        if released.is_empty() {
            self.world
                .say("This is the first release, so there is none to list new commits since.");
            return Ok(());
        }
        let repo = self.config.repo.display().to_string();
        let mut since = "All commits, as no earlier release is in this history".to_string();
        let mut range = "HEAD".to_string();
        for (version, object) in released.into_iter().rev() {
            let args = ["-C", &repo, "merge-base", "--is-ancestor", &object, "HEAD"];
            // Fails for a release that is not part of what is being released.
            if self.world.run(&Cmd::new("git", &args))?.ok {
                since = format!("Commits since {}", release_tag(version));
                range = format!("{object}..HEAD");
                break;
            }
        }
        let log = self.git(&["log", "--no-show-signature", "--format=%h %an: %s", &range])?;
        self.world.say(&format!(
            "{since}, newest first. If one is not yours, press Ctrl+C."
        ));
        // Not `lines`, which would hide a carriage return from the filter below.
        for commit in log.split('\n').take(LISTED_COMMITS) {
            // A commit's text could hold codes that change what the terminal shows.
            let commit: String = commit.chars().filter(|c| !c.is_control()).collect();
            self.world.say(&format!("  {commit}"));
        }
        let more = log.split('\n').count().saturating_sub(LISTED_COMMITS);
        if more > 0 {
            self.world
                .say(&format!("  and {more} more. To see all: git log {range}"));
        }
        Ok(())
    }

    /// A cargo command in the repo, with nothing from the environment that changes the build.
    fn cargo(&mut self, args: &[&str], env: &[(&str, &str)], show: bool) -> Outcome<String> {
        let mut cmd = Cmd::new(self.config.cargo.clone(), args);
        // Any of these would replace or add to the flags in .cargo/config.toml, which link the
        // C runtime in.
        for name in [
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_BUILD_RUSTFLAGS",
            "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS",
            "WR_CONNECT_RELEASE",
            "WR_CONNECT_KEEPER_EXE",
            "WR_CONNECT_PROOF_EXE",
            "WR_CONNECT_CLIENT_PACKAGE",
            // For the client's C code.
            "CC",
            "CFLAGS",
            "CL",
            "_CL_",
        ] {
            cmd.env.push((name.into(), None));
        }
        for (name, value) in env {
            cmd.env.push((name.to_string(), Some(value.to_string())));
        }
        cmd.show = show;
        // Cargo finds .cargo/config.toml from the folder it is started in.
        cmd.dir = Some(self.config.repo.clone());
        self.run(cmd).map(|output| output.stdout)
    }

    fn tests(&mut self) -> Outcome<()> {
        let repo = &self.config.repo;
        let manifest = repo.join("Cargo.toml").display().to_string();
        let proof = repo.join("proof/Cargo.toml").display().to_string();
        // Its own folder, because this program may be running from target/debug.
        let target = repo.join("target/publish/test").display().to_string();
        for manifest in [&manifest, &proof] {
            let common = [
                "--manifest-path",
                manifest,
                "--target-dir",
                &target,
                "--locked",
            ];
            self.cargo(
                &["fmt", "--manifest-path", manifest, "--all", "--check"],
                &[],
                true,
            )?;
            let mut clippy = vec!["clippy"];
            clippy.extend(common);
            // The client is only part of this with --workspace.
            clippy.extend(["--workspace", "--all-targets", "--", "-D", "warnings"]);
            self.cargo(&clippy, &[], true)?;
            let mut test = vec!["test"];
            test.extend(common);
            test.push("--workspace");
            self.cargo(&test, &[], true)?;
        }
        Ok(())
    }

    fn guest(&mut self) -> Outcome<Guest> {
        let out = self.config.repo.join("target/publish/guest");
        // Nothing of an earlier build can be taken for this one's.
        empty(&out)?;
        let script = self.config.repo.join("guest/build.ps1");
        let powershell = system32().join("WindowsPowerShell/v1.0/powershell.exe");
        let mut cmd = Cmd::new(
            powershell.display().to_string(),
            &[
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script.display().to_string(),
                "-Test",
                "-Out",
                &out.display().to_string(),
            ],
        );
        // A newer PowerShell sets it, and this one then does not find its own parts.
        cmd.env.push(("PSModulePath".into(), None));
        cmd.show = true;
        self.run(cmd).map_err(|_| {
            "The guest program could not be built, or one of its tests failed. The reason is above."
        })?;
        let licenses = String::from_utf8(read(&out.join("licenses.txt"))?)
            .map_err(|_| "The licences of the guest program are not text.")?;
        Ok(Guest {
            program: read(&out.join(GUEST_FILE))?,
            licenses,
        })
    }

    fn build(&mut self, guest: Guest) -> Outcome<Built> {
        let repo = &self.config.repo;
        let manifest = repo.join("Cargo.toml").display().to_string();
        let proof_manifest = repo.join("proof/Cargo.toml").display().to_string();
        let target = repo.join("target/publish/build");
        let out = target.join(TARGET).join("release");
        let target = target.display().to_string();
        let [proof, keeper, host, client, starter, setup] =
            ["proof", "keeper", "host", "client", "starter", "setup"]
                .map(|name| out.join(format!("wr-connect-{name}.exe")));
        let packed = repo.join("target/publish/client.package");
        // Added to the flags in .cargo/config.toml, which `--config` does not replace.
        // /Brepro leaves build times out, so the same source gives the same program.
        let flags = format!(
            "target.{TARGET}.rustflags=[\"-C\", \"link-arg=/Brepro\", \"-C\", \
             \"link-arg=/PDBALTPATH:%_PDB%\"]"
        );
        let build = |manifest: &str, package: &str, program: &str| {
            [
                "build",
                "--release",
                "--locked",
                "--manifest-path",
                manifest,
                "--package",
                package,
                "--bin",
                program,
                "--target",
                TARGET,
                "--target-dir",
                &target,
                "--config",
                &flags,
                // Keeps local paths out of the program.
                "--config",
                "profile.release.trim-paths=\"all\"",
                "--config",
                "profile.release.strip=\"symbols\"",
            ]
            .map(str::to_string)
        };
        let release = ("WR_CONNECT_RELEASE", "1");
        let embedded = [
            release,
            ("WR_CONNECT_KEEPER_EXE", &*keeper.display().to_string()),
            ("WR_CONNECT_PROOF_EXE", &*proof.display().to_string()),
        ];
        for (manifest, package, program, env) in [
            (
                &proof_manifest,
                "wr-connect-proof",
                "wr-connect-proof",
                &embedded[..1],
            ),
            (
                &manifest,
                "wr-connect-keeper",
                "wr-connect-keeper",
                &embedded[..1],
            ),
            (
                &manifest,
                "wr-connect-host",
                "wr-connect-host",
                &embedded[..],
            ),
            (
                &manifest,
                "wr-connect-client",
                "wr-connect-client",
                &embedded[..1],
            ),
            (
                &manifest,
                "wr-connect-setup",
                "wr-connect-starter",
                &embedded[..1],
            ),
        ] {
            let args = build(manifest, package, program);
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            self.cargo(&args, env, true)?;
        }

        let libraries = client::libraries(&self.config.repo)?;
        let notices = self.notices(&libraries, &guest.licenses)?.into_bytes();
        let file = |name: &str, bytes| File {
            name: name.into(),
            bytes,
        };
        let mut files = vec![
            file(STARTER_FILE, read(&starter)?),
            file(CLIENT_FILE, read(&client)?),
            file(GUEST_FILE, guest.program),
            file(NOTICES_FILE, notices.clone()),
        ];
        files.extend(client::dlls(libraries));
        self.world
            .say("Packing the client. This takes a minute or two.");
        let package = pack(&files)?;
        write(&packed, &package)?;
        let args = build(&manifest, "wr-connect-setup", "wr-connect-setup");
        let args: Vec<_> = args.iter().map(String::as_str).collect();
        let packed = packed.display().to_string();
        self.cargo(
            &args,
            &[release, ("WR_CONNECT_CLIENT_PACKAGE", &packed)],
            true,
        )?;
        Ok(Built {
            proof,
            keeper,
            host,
            setup,
            files,
            package,
            notices,
        })
    }

    /// The licences of everything by others that is in the programs.
    fn notices(&mut self, libraries: &[File], guest: &str) -> Outcome<String> {
        let mut crates = Vec::new();
        for (manifest, programs) in [
            (
                "Cargo.toml",
                &[
                    "wr-connect-client",
                    "wr-connect-host",
                    "wr-connect-keeper",
                    "wr-connect-setup",
                ][..],
            ),
            ("proof/Cargo.toml", &["wr-connect-proof"]),
        ] {
            let manifest = self.config.repo.join(manifest).display().to_string();
            let metadata = self.cargo(
                &[
                    "metadata",
                    "--format-version",
                    "1",
                    "--locked",
                    "--filter-platform",
                    TARGET,
                    "--manifest-path",
                    &manifest,
                ],
                &[],
                false,
            )?;
            crates.extend(notices::crates(&metadata, programs)?);
        }
        let texts = [
            ("FFmpeg", client::license(libraries, "ffmpeg/LICENSE.txt")?),
            ("SDL3", client::license(libraries, "sdl3/LICENSE.txt")?),
            (
                "Go, Tailscale and the others in wr-connect-guest.exe",
                guest,
            ),
        ];
        notices::notices(crates, &texts)
    }

    fn programs(&mut self, built: &Built) -> Outcome<()> {
        let (proof, keeper, host) = (&built.proof, &built.keeper, &built.host);
        let config = self.config;
        let repo = config.repo.display().to_string();
        let private = Private {
            folders: &[&config.user_folder, &config.cargo_home, &repo],
            user_name: &config.user_name,
        };
        let host_bytes = read(host)?;
        for (path, name) in [(proof, "proof"), (keeper, "keeper"), (host, "host")] {
            let bytes = read(path)?;
            programs::check_program(&bytes, &private, SYSTEM32_ONLY)
                .map_err(|why| format!("The built {name} {why}."))?;
            if name != "host" && !programs::contains(&host_bytes, &bytes) {
                return Err(format!(
                    "The built host does not contain the {name} that was just built."
                ));
            }
        }
        if host_bytes.len() as u64 > MAX_PACKAGE_BYTES {
            return Err("The host is larger than programs will download.".into());
        }
        // Neither word installs or changes anything.
        for (path, name, word) in [(host, "host", "status"), (keeper, "keeper", "version")] {
            self.reports(path, name, word)?;
        }
        Ok(())
    }

    /// Runs a built program with a word that changes nothing, and checks what it says it is.
    fn reports(&mut self, path: &Path, name: &str, word: &str) -> Outcome<()> {
        let output = self
            .world
            .run(&Cmd::new(path.display().to_string(), &[word]))?;
        // A development build adds to the line, so it does not match either.
        let expected = format!("{PRODUCT} {name} {}", self.config.version);
        let said = format!("{}\n{}", output.stdout, output.stderr);
        if !said
            .lines()
            .any(|line| line.trim_end().ends_with(&expected))
        {
            return Err(format!(
                "The built {name} does not report that it is \"{expected}\"."
            ));
        }
        Ok(())
    }

    fn client(&mut self, built: &Built) -> Outcome<()> {
        let config = self.config;
        let repo = config.repo.display().to_string();
        let private = Private {
            folders: &[&config.user_folder, &config.cargo_home, &repo],
            user_name: &config.user_name,
        };
        // Exactly this package is in the setup program, and it comes out as it went in.
        let setup = read(&built.setup)?;
        // Compressed bytes say nothing, and could look like a short user name by chance.
        let without = programs::blank(&setup, &built.package)
            .ok_or("The built setup does not contain the client that was just built.")?;
        if unpack(&built.package)? != built.files {
            return Err("The packed client does not come out as it went in.".into());
        }
        programs::check_program(&without, &private, SYSTEM32_ONLY)
            .map_err(|why| format!("The built setup {why}."))?;
        for (file, name, flags) in [
            (STARTER_FILE, "starter", Some(SYSTEM32_ONLY)),
            (CLIENT_FILE, "client", Some(SYSTEM32_AND_OWN_FOLDER)),
            (GUEST_FILE, "guest program", None),
        ] {
            let program = built.files.iter().find(|f| f.name == file);
            let program = program.ok_or_else(|| format!("The package is without {file}."))?;
            match flags {
                Some(flags) => programs::check_program(&program.bytes, &private, flags),
                None => programs::check_go_program(&program.bytes, &private),
            }
            .map_err(|why| format!("The built {name} {why}."))?;
        }
        // The user name may well be in somebody's licence.
        let folders_only = Private {
            user_name: "",
            ..private
        };
        programs::find_private(&built.notices, &folders_only)
            .map_err(|why| format!("The file with the licences {why}."))?;
        client::check_complete(&built.files, &system32())?;
        if setup.len() as u64 > MAX_PACKAGE_BYTES {
            return Err("The client is larger than programs will download.".into());
        }

        // Started from the files that people get, with nothing else beside them.
        let folder = config.repo.join("target/publish/client-files");
        empty(&folder)?;
        for file in &built.files {
            write(&folder.join(&file.name), &file.bytes)?;
        }
        // With nobody to talk to, it only starts and ends.
        self.run(Cmd::new(folder.join(GUEST_FILE).display().to_string(), &[]))
            .map_err(|why| format!("The built guest program does not start. {why}"))?;
        self.reports(&folder.join(CLIENT_FILE), "client", "--help")?;
        self.reports(&built.setup, "setup", "--check")
    }

    fn sign(
        &mut self,
        manifest: &[u8],
        secret: &SecretKey,
        public: &PublicKey,
    ) -> Outcome<Vec<u8>> {
        let comment = format!("{PRODUCT} {}", self.config.version);
        minisign::sign(
            Some(public),
            secret,
            Cursor::new(manifest),
            Some(&comment),
            None,
        )
        .map(|signature| signature.into_string().into_bytes())
        .map_err(|_| "Signing failed.".into())
    }

    fn confirm(&mut self, ready: &Ready) -> Outcome<()> {
        self.step("Your confirmation");
        let version = self.config.version;
        self.world.say(&format!(
            "About to publish {PRODUCT} {version} to github.com/{UPDATE_REPO}.\n\
             Source commit: {}\n\
             Host program: {} bytes, SHA-256 {}\n\
             Client: {} bytes, SHA-256 {}\n\
             Installed hosts will download and run the host program, with full rights.",
            ready.commit,
            ready.host.size,
            ready.host.sha256,
            ready.client.size,
            ready.client.sha256
        ));
        let answer = self
            .world
            .ask(&format!("Type {version} and press Enter to publish:"))?;
        if answer != version.to_string() {
            return Err("That was not the version, so the release was cancelled.".into());
        }
        Ok(())
    }

    /// Tag, draft, publish and check. Each failure says what is left on GitHub.
    fn ship(&mut self, ready: &Ready) -> Outcome<()> {
        let tag = release_tag(self.config.version);
        self.step(&format!("Tagging the source as {tag}"));
        self.tag(&tag, &ready.commit)?;

        self.step("Uploading to a draft release, which nobody else can see");
        if let Err(why) = self.draft(&tag, ready) {
            return Err(self.clean_up(&tag, why));
        }

        self.step("Publishing it as the latest release");
        if let Err(why) = self.gh(&["release", "edit", &tag, "--draft=false", "--latest"]) {
            // The request may have reached GitHub even though gh reported a failure.
            match self.is_draft(&tag) {
                Ok(true) => return Err(self.clean_up(&tag, why)),
                Ok(false) => self
                    .world
                    .say("GitHub did publish it. Checking the download."),
                Err(_) => {
                    return Err(format!(
                        "{why}\nIt is NOT KNOWN whether {tag} was published. Look at \
                         github.com/{UPDATE_REPO}/releases.\n\
                         If it is there as \"Latest\", it is published. Check it with:\n  \
                         {VERIFY_COMMAND}\n\
                         If it is there as \"Draft\", delete it with:\n  {}\n{}",
                        delete_release(&tag),
                        next_version(self.config.version)
                    ));
                }
            }
        }

        self.step("Downloading it as anyone would, without signing in, and checking it");
        match self.check_download(ready) {
            Ok(()) => {}
            Err(Bad::Wrong(why)) => return Err(self.withdraw(&tag, why)),
            Err(Bad::NotYet(why)) => {
                return Err(format!(
                    "{why}\n{tag} IS PUBLISHED, but its public download is not checked yet. \
                     Nothing is known to be wrong, so it was left in place. Check it later \
                     with:\n  {VERIFY_COMMAND}"
                ));
            }
        }
        self.world.say(&format!(
            "\n{PRODUCT} {} is published, and its public download is correct.",
            self.config.version
        ));
        Ok(())
    }

    fn tag(&mut self, tag: &str, commit: &str) -> Outcome<()> {
        let nothing = |why| format!("{why}\nNothing was published.");
        let changes = self
            .git(&["status", "--porcelain", "--untracked-files=all"])
            .map_err(nothing)?;
        if !changes.is_empty() || self.git(&["rev-parse", "HEAD"]).map_err(nothing)? != commit {
            return Err(nothing(
                "The source changed while the release was being built.".into(),
            ));
        }
        let message = format!("{PRODUCT} {}", self.config.version);
        self.git(&["tag", "-a", tag, "-m", &message, commit])
            .map_err(nothing)?;
        let name = format!("refs/tags/{tag}");
        let Err(why) = self.git(&["push", "origin", &name]) else {
            return Ok(());
        };
        // It may have arrived even though git reported a failure.
        let ours = self.git(&["rev-parse", &name]).map_err(nothing)?;
        match self.remote_ref(&name) {
            Ok(Some(object)) if object == ours => {
                self.world.say("The tag did reach GitHub. Going on.");
                Ok(())
            }
            Ok(None) => {
                // Nobody has seen this version, so it can be tried again.
                let left = match self.git(&["tag", "-d", tag]) {
                    Ok(_) => "You can try again with the same version.".to_string(),
                    Err(_) => next_version(self.config.version),
                };
                Err(format!("{why}\nNothing was published. {left}"))
            }
            _ => Err(format!(
                "{why}\nNothing was published, but the tag {tag} may be on GitHub.\n{}",
                next_version(self.config.version)
            )),
        }
    }

    fn draft(&mut self, tag: &str, ready: &Ready) -> Outcome<()> {
        let files: Vec<String> = ready
            .files
            .iter()
            .map(|(file, _)| file.display().to_string())
            .collect();
        let title = format!("{PRODUCT} {}", self.config.version);
        let mut args = vec!["release", "create", tag];
        args.extend(files.iter().map(String::as_str));
        args.extend(["--draft", "--verify-tag", "--title", &title, "--notes", ""]);
        self.gh(&args)?;
        let shown = self.gh(&["release", "view", tag, "--json", "assets"])?;
        let shown: serde_json::Value = serde_json::from_str(&shown)
            .map_err(|_| "Could not understand gh's description of the draft.")?;
        let assets = shown["assets"].as_array().cloned().unwrap_or_default();
        for (file, size) in &ready.files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if !assets
                .iter()
                .any(|asset| asset["name"] == *name && asset["size"] == *size)
            {
                return Err(format!("The draft does not hold all of {name}."));
            }
        }
        Ok(())
    }

    fn is_draft(&mut self, tag: &str) -> Outcome<bool> {
        let shown = self.gh(&["release", "view", tag, "--json", "isDraft"])?;
        let shown: serde_json::Value =
            serde_json::from_str(&shown).map_err(|_| "Could not understand gh.")?;
        shown["isDraft"]
            .as_bool()
            .ok_or_else(|| "Could not understand gh.".into())
    }

    /// Removes the draft this run made, never a published release. The tag stays, so that the
    /// version is not used again with other contents.
    fn clean_up(&mut self, tag: &str, why: String) -> String {
        self.world.say("Removing the unfinished draft.");
        let left = if self.remove_draft(tag) {
            String::new()
        } else {
            format!(
                "A draft may be left. Delete it with:\n  {}\n",
                delete_release(tag)
            )
        };
        format!(
            "{why}\nNothing was published.\n{left}{}",
            next_version(self.config.version)
        )
    }

    /// Whether the draft is now gone.
    fn remove_draft(&mut self, tag: &str) -> bool {
        match self.is_draft(tag) {
            Ok(true) => self.gh(&["release", "delete", tag, "--yes"]).is_ok(),
            Ok(false) => false,
            // There may be no draft at all, if creating it failed.
            Err(_) => self
                .gh(&["release", "list", "--limit", "200", "--json", "tagName"])
                .is_ok_and(|listed| !listed.contains(&format!("\"{tag}\""))),
        }
    }

    /// Takes back a release whose public download is wrong. The tag stays, as in `clean_up`.
    fn withdraw(&mut self, tag: &str, why: String) -> String {
        self.world
            .say("The public download is wrong. Taking the release back.");
        let next = next_version(self.config.version);
        if let Err(refused) = self.gh(&["release", "edit", tag, "--draft=true"])
            && !matches!(self.is_draft(tag), Ok(true))
        {
            return format!(
                "{why}\n{tag} IS PUBLISHED with a wrong download, and could not be taken back.\n\
                 {refused}\n\
                 If the repo has \"immutable releases\" turned on, GitHub does not let a release \
                 become a draft again, but it can still be deleted. Do this now, whatever the \
                 reason was:\n  {}\n{next}",
                delete_release(tag)
            );
        }
        let left = if self.remove_draft(tag) {
            String::new()
        } else {
            format!(
                "A draft that nobody else can see is left. Delete it with:\n  {}\n",
                delete_release(tag)
            )
        };
        format!("{why}\n{tag} was public for a moment and has been taken back.\n{left}{next}")
    }

    /// Keeps trying for minutes, because GitHub can be slow to show a new release. Stops at once
    /// if the files are wrong.
    fn check_download(&mut self, ready: &Ready) -> Result<(), Bad> {
        let mut files_checked = false;
        let mut tries = 1;
        loop {
            let mut result = Ok(());
            if !files_checked {
                result = self.check_files(Some(ready));
                files_checked = result.is_ok();
            }
            match result.and_then(|()| self.check_latest()) {
                Err(Bad::NotYet(why)) if tries < DOWNLOAD_TRIES => {
                    tries += 1;
                    self.world.say(&format!(
                        "Not there yet: {why}\nTry {tries} of {DOWNLOAD_TRIES} is in {} seconds.",
                        DOWNLOAD_PAUSE.as_secs()
                    ));
                    self.world.wait(DOWNLOAD_PAUSE);
                }
                result => return result,
            }
        }
    }

    /// Downloads the files of exactly this version, and checks them as the keeper would. After
    /// an upload, they must also be the files just made.
    fn check_files(&mut self, made: Option<&Ready>) -> Result<(), Bad> {
        let config = self.config;
        let address = |file: &str| package_url(config.version, file);
        let manifest = self.fetch(address(MANIFEST_FILE), MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
        let signature = self.fetch(address(SIGNATURE_FILE), SIGNATURE_FILE, MAX_SIGNATURE_BYTES)?;
        if made.is_some_and(|made| manifest != made.manifest || signature != made.signature) {
            return Err(Bad::Wrong(
                "The manifest or signature on GitHub is not the one just uploaded.".into(),
            ));
        }
        let manifest =
            verify(&config.keys, config.version, &manifest, &signature).map_err(Bad::Wrong)?;
        let mut check = |package: &Package, file| {
            let program = self.fetch(address(&package.file), file, MAX_PACKAGE_BYTES)?;
            verify_package(package, program.as_slice()).map_err(Bad::Wrong)
        };
        check(
            manifest.package(HOST_PACKAGE).map_err(Bad::Wrong)?,
            HOST_FILE,
        )?;
        match manifest.package(CLIENT_PACKAGE) {
            Ok(client) => check(client, CLIENT_SETUP_FILE),
            // Nothing is wrong with that. One just made has it, as its manifest was compared.
            Err(_) => {
                self.world
                    .say("This release is from before the client was part of releases.");
                Ok(())
            }
        }
    }

    /// Checks that programs looking for the latest release get this one. An older one here is
    /// only GitHub being slow, so nothing found here means the files are wrong.
    fn check_latest(&mut self) -> Result<(), Bad> {
        let config = self.config;
        let manifest = self.fetch(latest_url(MANIFEST_FILE), MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
        let signature = self.fetch(
            latest_url(SIGNATURE_FILE),
            SIGNATURE_FILE,
            MAX_SIGNATURE_BYTES,
        )?;
        verify(&config.keys, config.version, &manifest, &signature)
            .map(|_| ())
            .map_err(|why| {
                Bad::NotYet(format!(
                    "GitHub does not show {} as the latest release. {why}",
                    config.version
                ))
            })
    }

    /// Downloads into a folder only used here. A failure never means that the file is wrong.
    fn fetch(&mut self, url: Option<String>, name: &str, limit: u64) -> Result<Vec<u8>, Bad> {
        let folder = self.config.repo.join("target/publish/download");
        fs::create_dir_all(&folder)
            .map_err(|e| format!("Could not create {}: {e}.", folder.display()))
            .and_then(|()| self.download(url, &folder.join(name), limit))
            .map_err(Bad::NotYet)
    }

    /// An anonymous download with the curl that comes with Windows.
    fn download(&mut self, url: Option<String>, to: &Path, limit: u64) -> Outcome<Vec<u8>> {
        let url = url.ok_or("Updates are turned off, so there is nothing to download.")?;
        // An old file must not pass for a new download.
        let _ = fs::remove_file(to);
        let path = to.display().to_string();
        let limit_text = limit.to_string();
        self.run(Cmd::new(
            curl(),
            &[
                // Must be first: reads no settings file, so no saved sign-in is used.
                "-q",
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=https",
                "--connect-timeout",
                "20",
                "--max-time",
                "600",
                // Gives up on a dropped connection after 30 seconds.
                "--speed-limit",
                "1000",
                "--speed-time",
                "30",
                "--max-filesize",
                &limit_text,
                "--output",
                &path,
                &url,
            ],
        ))
        .map_err(|why| format!("Could not download {url}. {why}"))?;
        read(to)
    }
}

fn system32() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&root).join("System32")
}

/// The curl that comes with Windows, not whichever is first on the path.
fn curl() -> String {
    system32().join("curl.exe").display().to_string()
}

fn package(file: &str, program: &[u8]) -> Outcome<Package> {
    Ok(Package {
        file: file.into(),
        size: program.len() as u64,
        sha256: sha256(program).map_err(|e| format!("Could not hash: {e}."))?,
    })
}

fn verify(
    keys: &PublicKeys,
    version: Version,
    manifest: &[u8],
    signature: &[u8],
) -> Outcome<Manifest> {
    let manifest = verify_with_test_keys(manifest, signature, keys)?;
    if manifest.version != version {
        return Err(format!("The manifest is for version {}.", manifest.version));
    }
    manifest.package(HOST_PACKAGE)?;
    Ok(manifest)
}

fn is_update_repo(url: &str) -> bool {
    let url = url.strip_suffix('/').unwrap_or(url);
    let url = url.strip_suffix(".git").unwrap_or(url);
    [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .filter_map(|start| url.strip_prefix(start))
    .any(|repo| !repo.is_empty() && repo.eq_ignore_ascii_case(UPDATE_REPO))
}

/// What to do once a version number is used up.
fn next_version(version: Version) -> String {
    format!(
        "Never use {version} again: a computer that has it would ignore a changed one. If its tag \
         exists, leave it. Before the next release, raise the version in Cargo.toml, run \
         \"cargo check\" (it updates Cargo.lock), then commit both files and push."
    )
}

/// Works for a draft, a published and an immutable release. It leaves the tag.
fn delete_release(tag: &str) -> String {
    format!("gh release delete {tag} --yes --repo {UPDATE_REPO}")
}

fn read(file: &Path) -> Outcome<Vec<u8>> {
    fs::read(file).map_err(|e| format!("Could not read {}: {e}.", file.display()))
}

/// Makes the folder, without anything in it.
fn empty(folder: &Path) -> Outcome<()> {
    if folder.exists() {
        fs::remove_dir_all(folder)
            .map_err(|e| format!("Could not empty {}: {e}.", folder.display()))?;
    }
    fs::create_dir_all(folder).map_err(|e| format!("Could not create {}: {e}.", folder.display()))
}

fn write(file: &Path, bytes: &[u8]) -> Outcome<()> {
    fs::write(file, bytes).map_err(|e| format!("Could not write {}: {e}.", file.display()))
}
