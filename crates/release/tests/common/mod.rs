//! A pretend computer: git, gh, cargo, curl and the built programs.

// Each test file uses only some of these.
#![allow(dead_code)]

use minisign::{KeyAlgorithm, KeyPair, SecretKeyBox};
use std::collections::BTreeMap;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use wr_connect_release::publish::{Config, Mode, release, verify_public};
use wr_connect_release::{Cmd, Output, Real, World};
use wr_connect_update::keys::PublicKeys;
use wr_connect_update::manifest::sha256;
use wr_connect_update::{Outcome, Version};

pub const PASSPHRASE: &str = "correct horse battery staple";
pub const COMMIT: &str = "1111111111111111111111111111111111111111";

/// A folder deleted at the end of the test.
pub struct Temp(PathBuf);

impl Temp {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wr-connect-release-test-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Deref for Temp {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Throwaway keys that are not on the test key list, so a release accepts them.
pub struct Keys {
    pub main: String,
    pub backup: String,
    /// Text of the two encrypted private key files.
    pub main_file: String,
    pub backup_file: String,
}

pub fn keys() -> &'static Keys {
    static KEYS: OnceLock<Keys> = OnceLock::new();
    KEYS.get_or_init(|| {
        let make = || {
            let pair =
                KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some(PASSPHRASE.into()))
                    .unwrap();
            let file = pair.sk.to_box(Some("throwaway")).unwrap().into_string();
            (pair.pk.to_base64(), file)
        };
        let (main, main_file) = make();
        let (backup, backup_file) = make();
        Keys {
            main,
            backup,
            main_file,
            backup_file,
        }
    })
}

/// A minimal 64-bit Windows program that passes the checks, followed by `extra`.
pub fn program(dll: &str, flags: u16, extra: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 0x600];
    let mut put = |at: usize, value: &[u8]| bytes[at..at + value.len()].copy_from_slice(value);
    put(0, b"MZ");
    put(0x3c, &0x40u32.to_le_bytes());
    put(0x40, b"PE\0\0");
    put(0x46, &1u16.to_le_bytes()); // sections
    put(0x54, &240u16.to_le_bytes()); // size of the optional header
    put(0x58, &0x20bu16.to_le_bytes());
    put(0x58 + 108, &16u32.to_le_bytes()); // tables
    put(0x58 + 112 + 8, &0x1100u32.to_le_bytes()); // imports
    put(0x58 + 112 + 80, &0x1000u32.to_le_bytes()); // load config
    put(0x148 + 12, &0x1000u32.to_le_bytes());
    put(0x148 + 16, &0x400u32.to_le_bytes());
    put(0x148 + 20, &0x200u32.to_le_bytes());
    put(0x200, &0x100u32.to_le_bytes());
    put(0x200 + 78, &flags.to_le_bytes());
    put(0x300 + 12, &0x1200u32.to_le_bytes()); // name of the one DLL
    put(0x400, dll.as_bytes());
    bytes.extend_from_slice(extra);
    bytes
}

/// Pretend Go, as the script that fetches it leaves it.
fn go(repo: &Path) {
    let hash = sha256(&b"go"[..]).unwrap();
    fs::create_dir_all(repo.join("third_party/go")).unwrap();
    fs::write(
        repo.join("third_party/go/fetched-sha256.txt"),
        format!("{hash}\r\n"),
    )
    .unwrap();
    let script = repo.join("crates/client/fetch-libraries.ps1");
    fs::write(script, format!("Sha256 = '{hash}'")).unwrap();
}

/// Pretend FFmpeg and SDL3, and the list with their hashes.
fn libraries(repo: &Path) {
    let mut list = String::from("# a comment\n");
    for (path, dll) in [
        ("ffmpeg/bin/avcodec-63.dll", "swresample-7.dll"),
        ("ffmpeg/bin/swresample-7.dll", "KERNEL32.dll"),
        ("ffmpeg/LICENSE.txt", ""),
        ("sdl3/LICENSE.txt", ""),
    ] {
        let bytes = match dll {
            "" => path.into(),
            _ => program(dll, 0, path.as_bytes()),
        };
        let file = repo.join("third_party").join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        list += &format!("{}  {path}\n", sha256(&bytes[..]).unwrap());
        fs::write(file, bytes).unwrap();
    }
    fs::create_dir_all(repo.join("crates/client")).unwrap();
    fs::write(repo.join("crates/client/windows-libraries.sha256"), list).unwrap();
}

/// A pretend package by somebody else.
fn packages(folder: &Path) {
    fs::create_dir(folder).unwrap();
    let text = "Copyright Example\nApache License\nVersion 2.0";
    fs::write(folder.join("LICENSE-APACHE"), text).unwrap();
}

/// What `cargo metadata` says of our programs, which all use that package.
fn metadata(folder: &Path) -> String {
    let (mut packages, mut nodes) = (Vec::new(), Vec::new());
    let mut add = |name: &str, source: Option<&str>, uses: &[&str]| {
        packages.push(serde_json::json!({
            "id": name, "name": name, "version": "1.2.3", "source": source,
            "license": "Apache-2.0", "authors": ["Example"],
            "manifest_path": folder.join("Cargo.toml"),
        }));
        let deps = uses
            .iter()
            .map(|name| serde_json::json!({"pkg": name, "dep_kinds": [{"kind": null}]}));
        nodes.push(serde_json::json!({"id": name, "deps": deps.collect::<Vec<_>>()}));
    };
    for name in ["client", "host", "keeper", "setup", "proof"] {
        add(&format!("wr-connect-{name}"), None, &["example"]);
    }
    add("example", Some("registry"), &[]);
    serde_json::json!({"packages": packages, "resolve": {"nodes": nodes}}).to_string()
}

pub struct Fake {
    pub dir: Temp,
    /// Every command run, as one line.
    pub log: Vec<String>,
    pub commands: Vec<Cmd>,
    pub said: String,
    /// The command with this number fails, and so does every identical one after it.
    pub fail_at: Option<usize>,
    failing: Vec<String>,
    /// Any command containing this text fails.
    pub fail_text: Vec<&'static str>,
    /// The publishing command works but reports failure.
    pub publish_lies: bool,
    /// The same for pushing the tag.
    pub push_lies: bool,
    /// What `dirty` and the current commit become while the tests run.
    pub changed_by_build: Option<(&'static str, &'static str)>,
    pub head: &'static str,
    /// Pauses before downloads work, and before `latest` shows the new release.
    pub offline_for: u32,
    pub latest_after: u32,
    pub waits: u32,
    /// Wrong passphrases typed before the right one.
    pub typos: u32,
    pub dirty: &'static str,
    pub branch: &'static str,
    pub remote: &'static str,
    pub remote_main: &'static str,
    pub visibility: &'static str,
    /// Releases already on GitHub: tag and whether it is a draft.
    pub releases: Vec<(String, bool)>,
    pub local_tags: Vec<String>,
    pub remote_tags: Vec<String>,
    /// Files of the release made by this run.
    pub assets: BTreeMap<String, Vec<u8>>,
    /// Changes what the public download returns for this file.
    pub corrupt: Option<&'static str>,
    pub answer: &'static str,
    pub passphrase: &'static str,
    /// Extra bytes, DLL name and load flags of the built programs, by name.
    pub extra: BTreeMap<&'static str, Vec<u8>>,
    pub dll: &'static str,
    pub flags: u16,
    pub embed: bool,
    pub embed_client: bool,
    /// The DLL that the built client needs.
    pub client_dll: &'static str,
    pub dev_build: bool,
    /// The built guest program.
    pub guest: Vec<u8>,
    /// Use the real git, in the temporary repo.
    pub real_git: bool,
}

impl Fake {
    pub fn new() -> Self {
        let dir = Temp::new();
        fs::create_dir(dir.join("repo")).unwrap();
        fs::write(dir.join("main.key"), &keys().main_file).unwrap();
        libraries(&dir.join("repo"));
        go(&dir.join("repo"));
        packages(&dir.join("packages"));
        Self {
            dir,
            log: Vec::new(),
            commands: Vec::new(),
            said: String::new(),
            fail_at: None,
            failing: Vec::new(),
            fail_text: Vec::new(),
            publish_lies: false,
            push_lies: false,
            changed_by_build: None,
            head: COMMIT,
            offline_for: 0,
            latest_after: 0,
            waits: 0,
            typos: 0,
            dirty: "",
            branch: "main",
            remote: "https://github.com/landonbakken/WR-Connect.git",
            remote_main: COMMIT,
            visibility: "PUBLIC",
            releases: vec![("v0.0.9".into(), false)],
            local_tags: Vec::new(),
            remote_tags: Vec::new(),
            assets: BTreeMap::new(),
            corrupt: None,
            answer: "0.1.0",
            passphrase: PASSPHRASE,
            extra: BTreeMap::new(),
            dll: "KERNEL32.dll",
            flags: 0x800,
            embed: true,
            embed_client: true,
            client_dll: "avcodec-63.dll",
            dev_build: false,
            guest: program("kernel32.dll", 0, b"guest"),
            real_git: false,
        }
    }

    pub fn repo(&self) -> PathBuf {
        self.dir.join("repo")
    }

    pub fn config(&self) -> Config<'static> {
        Config {
            repo: self.repo(),
            keys: PublicKeys {
                main: &keys().main,
                backup: &keys().backup,
            },
            version: Version {
                major: 0,
                minor: 1,
                patch: 0,
            },
            key_file: self.dir.join("main.key"),
            cargo: "cargo".into(),
            user_folder: "C:\\Users\\someone".into(),
            cargo_home: "C:\\Users\\someone\\.cargo".into(),
            user_name: "someone".into(),
        }
    }

    pub fn release(&mut self, mode: Mode) -> Outcome<()> {
        let config = self.config();
        release(self, &config, mode)
    }

    pub fn verify(&mut self) -> Outcome<()> {
        let config = self.config();
        verify_public(self, &config)
    }

    /// Puts another manifest in the release, signed with the main key.
    pub fn publish_manifest(&mut self, manifest: &[u8]) {
        let secret = SecretKeyBox::from_string(&keys().main_file)
            .and_then(|key| key.into_secret_key(Some(PASSPHRASE.into())))
            .unwrap();
        let signature = minisign::sign(None, &secret, manifest, None, None).unwrap();
        let names = ["release-manifest.json", "release-manifest.json.sig"];
        let files = [manifest.to_vec(), signature.into_string().into_bytes()];
        for (name, bytes) in names.into_iter().zip(files) {
            self.assets.insert(name.into(), bytes);
        }
    }

    /// Whether anyone could download the release.
    pub fn public(&self) -> bool {
        self.releases
            .iter()
            .any(|(tag, draft)| tag == "v0.1.0" && !draft)
    }

    /// Whether the release or its draft is on GitHub.
    pub fn on_github(&self) -> bool {
        self.releases.iter().any(|(tag, _)| tag == "v0.1.0")
    }

    /// Whether the version is marked as used, here or on GitHub.
    pub fn tagged(&self) -> bool {
        !self.local_tags.is_empty() || !self.remote_tags.is_empty()
    }

    pub fn ran(&self, text: &str) -> bool {
        self.log.iter().any(|line| line.contains(text))
    }

    fn git(&mut self, args: &[&str]) -> Option<String> {
        let tag_object = "2222222222222222222222222222222222222222";
        Some(match args {
            ["status", ..] => self.dirty.into(),
            ["rev-parse", "--abbrev-ref", ..] => self.branch.into(),
            ["rev-parse", "HEAD"] => self.head.into(),
            ["rev-parse", _] => tag_object.into(),
            ["remote", "get-url", _] => self.remote.into(),
            ["ls-remote", "--tags", _] => {
                let line = |tag: &String| {
                    format!("{tag_object}\trefs/tags/{tag}\n{COMMIT}\trefs/tags/{tag}^{{}}\n")
                };
                self.remote_tags.iter().map(line).collect()
            }
            ["ls-remote", _, "refs/heads/main"] => {
                format!("{}\trefs/heads/main", self.remote_main)
            }
            ["ls-remote", _, name] => {
                let found = self.remote_tags.iter().any(|tag| name.ends_with(tag));
                if found {
                    format!("{tag_object}\t{name}")
                } else {
                    String::new()
                }
            }
            ["tag", "--list"] => self.local_tags.join("\n"),
            ["tag", "-a", name, "-m", _, _] => {
                self.local_tags.push(name.to_string());
                String::new()
            }
            ["tag", "-d", name] => {
                self.local_tags.retain(|tag| tag != name);
                String::new()
            }
            ["push", _, name] => {
                // A tag that was pushed is never deleted.
                let name = name.strip_prefix("refs/tags/")?;
                self.remote_tags.push(name.into());
                String::new()
            }
            _ => return None,
        })
    }

    fn gh(&mut self, args: &[&str]) -> Option<String> {
        Some(match args {
            ["--version"] | ["auth", "status", ..] => String::new(),
            ["repo", "view", ..] => format!("{{\"visibility\":\"{}\"}}", self.visibility),
            ["release", "list", ..] => {
                let list: Vec<_> = self
                    .releases
                    .iter()
                    .map(|(tag, draft)| serde_json::json!({"tagName": tag, "isDraft": draft}))
                    .collect();
                serde_json::Value::from(list).to_string()
            }
            ["release", "create", tag, rest @ ..] => {
                assert!(rest.contains(&"--draft") && rest.contains(&"--verify-tag"));
                for file in rest.iter().take_while(|word| !word.starts_with("--")) {
                    let name = Path::new(file).file_name().unwrap().to_str().unwrap();
                    self.assets.insert(name.into(), fs::read(file).unwrap());
                }
                self.releases.push((tag.to_string(), true));
                String::new()
            }
            ["release", "view", tag, "--json", what, ..] => {
                let (_, draft) = self.releases.iter().find(|(name, _)| name == tag)?;
                if *what == "isDraft" {
                    format!("{{\"isDraft\":{draft}}}")
                } else {
                    let assets: Vec<_> = self
                        .assets
                        .iter()
                        .map(|(name, bytes)| serde_json::json!({"name": name, "size": bytes.len()}))
                        .collect();
                    serde_json::json!({ "assets": assets }).to_string()
                }
            }
            ["release", "edit", tag, rest @ ..] => {
                let draft = rest.contains(&"--draft=true");
                assert!(draft || rest.contains(&"--latest"));
                self.releases.iter_mut().find(|(name, _)| name == tag)?.1 = draft;
                String::new()
            }
            ["release", "delete", tag, ..] => {
                let (_, draft) = self.releases.iter().find(|(name, _)| name == tag)?;
                assert!(*draft, "a published release must never be deleted");
                self.releases.retain(|(name, _)| name != tag);
                String::new()
            }
            _ => return None,
        })
    }

    fn cargo(&mut self, cmd: &Cmd, args: &[&str]) -> String {
        if let Some((dirty, head)) = self.changed_by_build
            && args.first() == Some(&"test")
        {
            (self.dirty, self.head) = (dirty, head);
        }
        if args.first() == Some(&"metadata") {
            return metadata(&self.dir.join("packages"));
        }
        if args.first() != Some(&"build") {
            return String::new();
        }
        let after = |flag: &str| args[args.iter().position(|a| *a == flag).unwrap() + 1];
        let name = after("--bin").strip_prefix("wr-connect-").unwrap();
        let folder = Path::new(after("--target-dir"))
            .join(after("--target"))
            .join("release");
        fs::create_dir_all(&folder).unwrap();
        let mut extra = self.extra.get(name).cloned().unwrap_or_default();
        extra.extend_from_slice(name.as_bytes());
        if name == "host" && self.embed {
            for other in ["proof", "keeper"] {
                let file = folder.join(format!("wr-connect-{other}.exe"));
                extra.extend(fs::read(file).unwrap());
            }
        }
        let package = cmd
            .env
            .iter()
            .rfind(|(name, _)| name == "WR_CONNECT_CLIENT_PACKAGE");
        if let Some((_, Some(package))) = package
            && self.embed_client
        {
            extra.extend(fs::read(package).unwrap());
        }
        let (dll, flags) = match name {
            // It loads the libraries beside it too.
            "client" => (self.client_dll, self.flags | self.flags >> 2),
            _ => (self.dll, self.flags),
        };
        let file = folder.join(format!("wr-connect-{name}.exe"));
        fs::write(file, program(dll, flags, &extra)).unwrap();
        String::new()
    }

    /// Plays `guest/build.ps1`.
    fn powershell(&mut self, args: &[&str]) -> Option<String> {
        let script = args[args.iter().position(|a| *a == "-File")? + 1];
        assert_eq!(Path::new(script), self.repo().join("guest/build.ps1"));
        assert!(args.contains(&"-Test"));
        let out = Path::new(args[args.iter().position(|a| *a == "-Out")? + 1]);
        assert_eq!(fs::read_dir(out).unwrap().count(), 0);
        fs::write(out.join("wr-connect-guest.exe"), &self.guest).unwrap();
        fs::write(out.join("licenses.txt"), "licence of a Go module").unwrap();
        Some(String::new())
    }

    fn curl(&mut self, args: &[&str]) -> Option<String> {
        if args == ["--version"] {
            return Some(String::new());
        }
        assert_eq!(args[0], "-q", "curl must read no settings file");
        let to = args[args.iter().position(|a| *a == "--output")? + 1];
        let url = *args.last()?;
        assert!(url.starts_with("https://github.com/landonbakken/WR-Connect/releases/"));
        let name = url.rsplit('/').next()?;
        if !self.public() {
            return None;
        }
        if self.waits < self.offline_for {
            return None;
        }
        if url.contains("/latest/") && self.waits < self.latest_after {
            fs::write(to, "an older release").unwrap();
            return Some(String::new());
        }
        let mut bytes = self.assets.get(name)?.clone();
        if self.corrupt == Some(name) {
            bytes.push(b' ');
        }
        fs::write(to, bytes).unwrap();
        Some(String::new())
    }
}

impl World for Fake {
    fn run(&mut self, cmd: &Cmd) -> Outcome<Output> {
        let program = Path::new(&cmd.program)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mut args: Vec<&str> = cmd.args.iter().map(String::as_str).collect();
        let line = format!("{program} {}", args.join(" "));
        if self.fail_at == Some(self.log.len()) {
            self.failing.push(line.clone());
        }
        let fails =
            self.failing.contains(&line) || self.fail_text.iter().any(|text| line.contains(text));
        self.log.push(line.clone());
        self.commands.push(cmd.clone());
        if fails {
            return Ok(Output {
                stderr: "pretend failure".into(),
                ..Output::default()
            });
        }
        let stdout = match program.as_str() {
            "git" if self.real_git && args.first() == Some(&"-C") => {
                if args[2..] == ["remote", "get-url", "origin"] {
                    Some(self.remote.into())
                } else {
                    return Real.run(cmd);
                }
            }
            "git" if args == ["--version"] => Some(String::new()),
            "git" => {
                args.drain(0..2);
                self.git(&args)
            }
            "gh" => {
                // The repo is named on every release command.
                if args.ends_with(&["--repo", "landonbakken/WR-Connect"]) {
                    args.truncate(args.len() - 2);
                }
                self.gh(&args)
            }
            "cargo" => Some(self.cargo(cmd, &args)),
            "curl" => self.curl(&args),
            "powershell" => self.powershell(&args),
            "wr-connect-guest" if args.is_empty() => Some(String::new()),
            "wr-connect-host" | "wr-connect-keeper" | "wr-connect-client" | "wr-connect-setup" => {
                if program == "wr-connect-client" {
                    // Only beside its libraries.
                    let folder = Path::new(&cmd.program).parent().unwrap();
                    assert!(folder.join("avcodec-63.dll").exists());
                    assert!(folder.join("WR-Connect-Notices.txt").exists());
                }
                let note = if self.dev_build {
                    " (development build)"
                } else {
                    ""
                };
                let name = program.strip_prefix("wr-connect-").unwrap();
                Some(format!("This program: WR-Connect {name} 0.1.0{note}\r\n"))
            }
            _ => None,
        };
        let ok = stdout.is_some();
        let lies = self.publish_lies && line.contains("--draft=false")
            || self.push_lies && line.contains(" push ");
        Ok(Output {
            ok: ok && !lies,
            stdout: stdout.unwrap_or_default(),
            stderr: String::new(),
        })
    }

    fn say(&mut self, text: &str) {
        self.said += text;
        self.said.push('\n');
    }

    fn ask(&mut self, _: &str) -> Outcome<String> {
        self.log.push("ask".into());
        Ok(self.answer.into())
    }

    fn secret(&mut self, _: &str) -> Outcome<String> {
        self.log.push("passphrase".into());
        self.said += "(passphrase asked)\n";
        if self.typos > 0 {
            self.typos -= 1;
            return Ok("a typing mistake".into());
        }
        Ok(self.passphrase.into())
    }

    fn wait(&mut self, _: Duration) {
        self.waits += 1;
    }
}

pub fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        // Some terminals set this to "explicit", which refuses the stand-in for GitHub.
        .args(["-c", "safe.bareRepository=all"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A repo with one commit, pushed to a bare repo beside it.
pub fn repos() -> Fake {
    let mut fake = Fake::new();
    fake.real_git = true;
    let (repo, origin) = (fake.repo(), fake.dir.join("origin.git"));
    git(&fake.dir, &["init", "--bare", "origin.git"]);
    git(&repo, &["init", "--initial-branch=main"]);
    for (name, value) in [
        ("user.name", "t"),
        ("user.email", "t@t.invalid"),
        ("tag.gpgsign", "false"),
    ] {
        git(&repo, &["config", name, value]);
    }
    fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "start"]);
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&repo, &["push", "origin", "main"]);
    fake
}
