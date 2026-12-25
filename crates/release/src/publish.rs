//! The `check` and `publish` commands.

use crate::programs::{self, Private};
use crate::{Cmd, Output, World, keys};
use minisign::{PublicKey, SecretKey};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::manifest::{
    HOST_PACKAGE, MANIFEST_FORMAT, Manifest, Package, sha256, verify_package, verify_with_test_keys,
};
use wr_connect_update::source::{
    HOST_FILE, MANIFEST_FILE, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES, MAX_SIGNATURE_BYTES,
    SIGNATURE_FILE, UPDATE_REPO, latest_url, package_url, release_tag,
};
use wr_connect_update::{Outcome, PRODUCT, Version};

const TARGET: &str = "x86_64-pc-windows-msvc";
const DOWNLOAD_TRIES: u32 = 5;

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
    package: Package,
    /// Manifest, signature and host program, in that order.
    files: [PathBuf; 3],
}

pub fn release(world: &mut impl World, config: &Config, mode: Mode) -> Outcome<()> {
    let steps = if mode == Mode::Check { 8 } else { 13 };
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
        self.step("Checking that this version is new");
        self.version_is_new()?;
        self.step("Checking the signing keys");
        let config = self.config;
        config.keys.check()?;
        keys::refuse_test_keys(&config.keys)?;
        let key = match mode {
            Mode::Check => None,
            Mode::Publish => Some(keys::open_signing_key(
                self.world,
                &config.key_file,
                &config.keys,
            )?),
        };
        self.step("Formatting, lint and tests (this takes a while)");
        self.tests()?;
        self.step("Building the proof, the keeper and the host");
        let [proof, keeper, host] = self.build()?;
        self.step("Checking the built programs");
        self.programs(&proof, &keeper, &host)?;
        self.step(match mode {
            Mode::Check => "Writing the release manifest (not signed)",
            Mode::Publish => "Writing and signing the release manifest, then verifying it",
        });
        let program = read(&host)?;
        let package = Package {
            file: HOST_FILE.into(),
            size: program.len() as u64,
            sha256: sha256(program.as_slice()).map_err(|e| format!("Could not hash: {e}."))?,
        };
        let manifest = Manifest {
            format: MANIFEST_FORMAT,
            product: PRODUCT.into(),
            version: config.version,
            packages: [(HOST_PACKAGE.to_string(), package.clone())].into(),
        }
        .to_bytes()?;
        let Some((secret, public)) = key else {
            return Ok(None);
        };
        let signature = self.sign(&manifest, &secret, &public)?;
        let folder = config.repo.join("target/publish/release-files");
        fs::create_dir_all(&folder)
            .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
        let files = [MANIFEST_FILE, SIGNATURE_FILE, HOST_FILE].map(|name| folder.join(name));
        for (file, bytes) in files.iter().zip([&manifest, &signature, &program]) {
            write(file, bytes)?;
        }
        // Verified as saved, by the code the keeper uses.
        verify(
            &config.keys,
            config.version,
            &read(&files[0])?,
            &read(&files[1])?,
        )
        .and_then(|()| verify_package(&package, read(&files[2])?.as_slice()))?;
        Ok(Some(Ready {
            commit,
            manifest,
            signature,
            package,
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

    fn version_is_new(&mut self) -> Outcome<()> {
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
        let mut newest = None;
        for release in &listed {
            let name = release["tagName"].as_str().unwrap_or("");
            let draft = release["isDraft"].as_bool().unwrap_or(false);
            if name == tag && draft {
                return Err(format!(
                    "A draft of {tag} is left over from an earlier try. Delete it with:\n  {}",
                    delete_commands(&tag)
                ));
            }
            if name == tag {
                return Err(already_released(version));
            }
            if !draft {
                let found = name
                    .strip_prefix('v')
                    .and_then(|v| v.parse::<Version>().ok());
                newest = newest.max(found);
            }
        }
        if let Some(newest) = newest.filter(|newest| *newest >= version) {
            return Err(format!(
                "Version {version} is not newer than the latest release, {newest}. Raise the \
                 version in Cargo.toml."
            ));
        }
        let local = self.git(&["tag", "--list", &tag])?;
        if !local.is_empty() || self.remote_ref(&format!("refs/tags/{tag}"))?.is_some() {
            return Err(format!(
                "The tag {tag} already exists but has no release. If an earlier try left it, \
                 delete it with:\n  git push origin :refs/tags/{tag}\n  git tag -d {tag}"
            ));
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
        Ok(())
    }

    /// A cargo command in the repo, with nothing from the environment that changes the build.
    fn cargo(&mut self, args: &[&str], env: &[(&str, &str)]) -> Outcome<()> {
        let mut cmd = Cmd::new(self.config.cargo.clone(), args);
        // Any of these would replace or add to the flags in .cargo/config.toml.
        for name in [
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "CARGO_BUILD_RUSTFLAGS",
            "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS",
            "WR_CONNECT_RELEASE",
            "WR_CONNECT_KEEPER_EXE",
            "WR_CONNECT_PROOF_EXE",
        ] {
            cmd.env.push((name.into(), None));
        }
        for (name, value) in env {
            cmd.env.push((name.to_string(), Some(value.to_string())));
        }
        cmd.show = true;
        // Cargo finds .cargo/config.toml from the folder it is started in.
        cmd.dir = Some(self.config.repo.clone());
        self.run(cmd).map(|_| ())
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
            )?;
            let mut clippy = vec!["clippy"];
            clippy.extend(common);
            clippy.extend(["--workspace", "--all-targets", "--", "-D", "warnings"]);
            self.cargo(&clippy, &[])?;
            let mut test = vec!["test"];
            test.extend(common);
            test.push("--workspace");
            self.cargo(&test, &[])?;
        }
        Ok(())
    }

    /// Returns the proof, keeper and host programs.
    fn build(&mut self) -> Outcome<[PathBuf; 3]> {
        let repo = &self.config.repo;
        let manifest = repo.join("Cargo.toml").display().to_string();
        let proof_manifest = repo.join("proof/Cargo.toml").display().to_string();
        let target = repo.join("target/publish/build");
        let out = target.join(TARGET).join("release");
        let target = target.display().to_string();
        let [proof, keeper, host] =
            ["proof", "keeper", "host"].map(|name| out.join(format!("wr-connect-{name}.exe")));
        // Added to the flags in .cargo/config.toml, which `--config` does not replace.
        // /Brepro leaves build times out, so the same source gives the same program.
        let flags = format!(
            "target.{TARGET}.rustflags=[\"-C\", \"link-arg=/Brepro\", \"-C\", \
             \"link-arg=/PDBALTPATH:%_PDB%\"]"
        );
        let build = |manifest: &str, package: &str| {
            [
                "build",
                "--release",
                "--locked",
                "--manifest-path",
                manifest,
                "--package",
                package,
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
        for (manifest, package, env) in [
            (&proof_manifest, "wr-connect-proof", &embedded[..1]),
            (&manifest, "wr-connect-keeper", &embedded[..1]),
            (&manifest, "wr-connect-host", &embedded[..]),
        ] {
            let args = build(manifest, package);
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            self.cargo(&args, env)?;
        }
        Ok([proof, keeper, host])
    }

    fn programs(&mut self, proof: &Path, keeper: &Path, host: &Path) -> Outcome<()> {
        let config = self.config;
        let repo = config.repo.display().to_string();
        let private = Private {
            folders: &[&config.user_folder, &config.cargo_home, &repo],
            user_name: &config.user_name,
        };
        let host_bytes = read(host)?;
        for (path, name) in [(proof, "proof"), (keeper, "keeper"), (host, "host")] {
            let bytes = read(path)?;
            programs::check_program(&bytes, &private)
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
            let output = self
                .world
                .run(&Cmd::new(path.display().to_string(), &[word]))?;
            // A development build adds to the line, so it does not match either.
            let expected = format!("{PRODUCT} {name} {}", config.version);
            let said = format!("{}\n{}", output.stdout, output.stderr);
            if !said
                .lines()
                .any(|line| line.trim_end().ends_with(&expected))
            {
                return Err(format!(
                    "The built {name} does not report that it is \"{expected}\"."
                ));
            }
        }
        Ok(())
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
             Installed hosts will download and run it, with full rights.",
            ready.commit, ready.package.size, ready.package.sha256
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
                         github.com/{UPDATE_REPO}/releases. To remove it:\n  {}",
                        delete_commands(&tag)
                    ));
                }
            }
        }

        self.step("Downloading it as anyone would, without signing in, and checking it");
        if let Err(why) = self.check_download(ready) {
            return Err(self.withdraw(&tag, why));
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
        if let Err(why) = self.git(&["push", "origin", &name]) {
            let ours = self.git(&["rev-parse", &name]).ok();
            let there = self.remote_ref(&name);
            let removed = match there {
                // It arrived after all, and it is the one just made.
                Ok(Some(object)) if Some(&object) == ours.as_ref() => {
                    self.git(&["push", "origin", &format!(":{name}")]).is_ok()
                }
                Ok(_) => true,
                Err(_) => false,
            };
            let _ = self.git(&["tag", "-d", tag]);
            let left = if removed {
                String::new()
            } else {
                format!("\nIf the tag {tag} is on GitHub, delete it:\n  git push origin :{name}")
            };
            return Err(format!("{why}\nNothing was published.{left}"));
        }
        Ok(())
    }

    fn draft(&mut self, tag: &str, ready: &Ready) -> Outcome<()> {
        let files = ready
            .files
            .each_ref()
            .map(|file| file.display().to_string());
        let title = format!("{PRODUCT} {}", self.config.version);
        self.gh(&[
            "release",
            "create",
            tag,
            &files[0],
            &files[1],
            &files[2],
            "--draft",
            "--verify-tag",
            "--title",
            &title,
            "--notes",
            "",
        ])?;
        let shown = self.gh(&["release", "view", tag, "--json", "assets"])?;
        let shown: serde_json::Value = serde_json::from_str(&shown)
            .map_err(|_| "Could not understand gh's description of the draft.")?;
        let assets = shown["assets"].as_array().cloned().unwrap_or_default();
        for (name, size) in [
            (MANIFEST_FILE, ready.manifest.len() as u64),
            (SIGNATURE_FILE, ready.signature.len() as u64),
            (HOST_FILE, ready.package.size),
        ] {
            if !assets
                .iter()
                .any(|asset| asset["name"] == name && asset["size"] == size)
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

    /// Removes the draft and tag this run made. Never removes a published release.
    fn clean_up(&mut self, tag: &str, why: String) -> String {
        self.world.say("Removing the unfinished draft and its tag.");
        if self.remove(tag) {
            format!("{why}\nNothing was published. The draft and tag were removed; try again.")
        } else {
            format!(
                "{why}\nNothing was published, but a draft or tag {tag} may be left. Remove it \
                 before trying again:\n  {}",
                delete_commands(tag)
            )
        }
    }

    /// Whether the draft and the tag are now gone.
    fn remove(&mut self, tag: &str) -> bool {
        let draft_gone = match self.is_draft(tag) {
            Ok(true) => self.gh(&["release", "delete", tag, "--yes"]).is_ok(),
            Ok(false) => false,
            // There may be no draft at all, if creating it failed.
            Err(_) => self
                .gh(&["release", "list", "--limit", "200", "--json", "tagName"])
                .is_ok_and(|listed| !listed.contains(&format!("\"{tag}\""))),
        };
        draft_gone
            && self
                .git(&["push", "origin", &format!(":refs/tags/{tag}")])
                .is_ok()
            && self.git(&["tag", "-d", tag]).is_ok()
    }

    /// Takes back a release whose public download is wrong.
    fn withdraw(&mut self, tag: &str, why: String) -> String {
        self.world.say("The check failed. Taking the release back.");
        if self.gh(&["release", "edit", tag, "--draft=true"]).is_err() {
            return format!(
                "{why}\n{tag} IS PUBLISHED but did not pass the check, and could not be taken \
                 back. Do this now:\n  gh release edit {tag} --draft=true --repo {UPDATE_REPO}"
            );
        }
        let left = if self.remove(tag) {
            "It was removed, with its tag.".to_string()
        } else {
            format!(
                "Nobody can download it now. Remove what is left:\n  {}",
                delete_commands(tag)
            )
        };
        format!(
            "{why}\n{tag} was public for a moment and has been taken back. {left}\nIf a computer \
             may have installed it, raise the version before releasing again."
        )
    }

    fn check_download(&mut self, ready: &Ready) -> Outcome<()> {
        let mut tries = 1;
        loop {
            let result = self.download_once(ready);
            if result.is_ok() || tries == DOWNLOAD_TRIES {
                return result;
            }
            // GitHub can take a moment to show a new release as the latest.
            tries += 1;
            self.world.say("Not there yet. Trying again shortly.");
            self.world.wait(Duration::from_secs(5));
        }
    }

    fn download_once(&mut self, ready: &Ready) -> Outcome<()> {
        let config = self.config;
        let folder = config.repo.join("target/publish/download");
        fs::create_dir_all(&folder)
            .map_err(|e| format!("Could not create {}: {e}.", folder.display()))?;
        let manifest = self.fetch(
            latest_url(MANIFEST_FILE),
            &folder.join(MANIFEST_FILE),
            MAX_MANIFEST_BYTES,
        )?;
        let signature = self.fetch(
            latest_url(SIGNATURE_FILE),
            &folder.join(SIGNATURE_FILE),
            MAX_SIGNATURE_BYTES,
        )?;
        if manifest != ready.manifest || signature != ready.signature {
            return Err("The latest release on GitHub is not the one just uploaded.".into());
        }
        verify(&config.keys, config.version, &manifest, &signature)?;
        let program = self.fetch(
            package_url(config.version, &ready.package.file),
            &folder.join(HOST_FILE),
            MAX_PACKAGE_BYTES,
        )?;
        verify_package(&ready.package, program.as_slice())
    }

    /// An anonymous download with the curl that comes with Windows.
    fn fetch(&mut self, url: Option<String>, to: &Path, limit: u64) -> Outcome<Vec<u8>> {
        let url = url.ok_or("Updates are turned off, so there is nothing to download.")?;
        // An old file must not pass for a new download. This folder is only used here.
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

/// The curl that comes with Windows, not whichever is first on the path.
fn curl() -> String {
    match std::env::var("SystemRoot") {
        Ok(root) => format!("{root}\\System32\\curl.exe"),
        Err(_) => "curl".into(),
    }
}

fn verify(keys: &PublicKeys, version: Version, manifest: &[u8], signature: &[u8]) -> Outcome<()> {
    let manifest = verify_with_test_keys(manifest, signature, keys)?;
    if manifest.version != version {
        return Err(format!("The manifest is for version {}.", manifest.version));
    }
    manifest.package(HOST_PACKAGE).map(|_| ())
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

fn already_released(version: Version) -> String {
    format!("Version {version} is already released. Raise the version in Cargo.toml.")
}

fn delete_commands(tag: &str) -> String {
    format!(
        "gh release delete {tag} --repo {UPDATE_REPO} --yes\n  \
         git push origin :refs/tags/{tag}\n  git tag -d {tag}"
    )
}

fn read(file: &Path) -> Outcome<Vec<u8>> {
    fs::read(file).map_err(|e| format!("Could not read {}: {e}.", file.display()))
}

fn write(file: &Path, bytes: &[u8]) -> Outcome<()> {
    fs::write(file, bytes).map_err(|e| format!("Could not write {}: {e}.", file.display()))
}
