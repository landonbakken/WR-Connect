//! The installer's order, against a pretend PC that can fail or lose power at any change.

use std::collections::BTreeMap;
use wr_connect_host::install::{Existing, Installed, Machine, install, uninstall};
use wr_connect_update::{Outcome, Version};

fn version(text: &str) -> Version {
    text.parse().unwrap()
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Folder {
    new: Option<&'static str>,
    program: Option<&'static str>,
    hash: Option<&'static str>,
}

impl Folder {
    fn whole(program: &'static str) -> Self {
        Self {
            new: None,
            program: Some(program),
            hash: Some(program),
        }
    }

    fn usable(&self) -> bool {
        self.program.is_some() && self.program == self.hash
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Disk {
    service: bool,
    running: bool,
    /// Windows restarts the keeper if it crashes.
    restarts: bool,
    program_folder: bool,
    data_folder: bool,
    state: bool,
    keeper: Option<&'static str>,
    new_keeper: Option<&'static str>,
    versions: BTreeMap<Version, Folder>,
}

#[derive(Clone, Copy, PartialEq)]
enum Trouble {
    None,
    /// The numbered change fails, once.
    Error(usize),
    /// Power is lost before the numbered change, and nothing after it happens.
    PowerCut(usize),
}

struct Pc {
    disk: Disk,
    own: Version,
    trouble: Trouble,
    changes: Vec<&'static str>,
    /// Something starts the keeper just before this change, and it saves its state.
    surprise: Option<&'static str>,
    old_hash: Option<&'static str>,
}

impl Pc {
    fn new(disk: Disk, own: &str, trouble: Trouble) -> Self {
        Self {
            disk,
            own: version(own),
            trouble,
            changes: Vec::new(),
            surprise: None,
            old_hash: None,
        }
    }

    fn change(&mut self, name: &'static str) -> Outcome<()> {
        if self.surprise == Some(name) {
            self.surprise = None;
            self.disk.running = true;
            self.disk.state = true;
        }
        self.changes.push(name);
        let number = self.changes.len();
        match self.trouble {
            Trouble::Error(at) if number == at => Err(format!("{name} failed")),
            Trouble::PowerCut(at) if number >= at => Err("no power".into()),
            _ => Ok(()),
        }
    }
}

impl Machine for Pc {
    fn existing(&mut self) -> Outcome<Existing> {
        Ok(Existing {
            service: self.disk.service,
            program_folder: self.disk.program_folder,
            data_folder: self.disk.data_folder,
        })
    }
    fn check_folders(&mut self) -> Outcome<()> {
        Ok(())
    }
    fn stop_and_wait(&mut self) -> Outcome<()> {
        // Turned off even if the rest of the step fails.
        if !matches!(self.trouble, Trouble::PowerCut(1)) {
            self.disk.restarts = false;
        }
        self.change("stop")?;
        self.disk.running = false;
        Ok(())
    }
    fn stop_again(&mut self) -> Outcome<()> {
        self.change("stop again")?;
        self.disk.running = false;
        Ok(())
    }
    fn restore_restarts(&mut self) -> Outcome<()> {
        self.change("restore restarts")?;
        self.disk.restarts = true;
        Ok(())
    }
    fn start_service(&mut self) -> Outcome<()> {
        self.change("start")?;
        assert!(self.disk.service, "started a service that is not there");
        self.disk.running = true;
        Ok(())
    }
    fn delete_state(&mut self) -> Outcome<()> {
        self.change("delete state")?;
        self.disk.state = false;
        Ok(())
    }
    fn secure_folders(&mut self) -> Outcome<()> {
        self.change("folders")?;
        self.disk.program_folder = true;
        self.disk.data_folder = true;
        Ok(())
    }
    fn write_new_keeper(&mut self) -> Outcome<()> {
        self.change("write keeper")?;
        self.disk.new_keeper = Some("new keeper");
        Ok(())
    }
    fn replace_keeper(&mut self) -> Outcome<()> {
        self.change("rename keeper")?;
        assert!(!self.disk.running, "replaced a running keeper");
        self.disk.keeper = self.disk.new_keeper.take();
        Ok(())
    }
    fn host_is_current(&mut self) -> Outcome<bool> {
        Ok(self
            .disk
            .versions
            .get(&self.own)
            .is_some_and(|folder| folder.usable() && folder.program == Some("this")))
    }
    fn delete_host_hash(&mut self) -> Outcome<()> {
        self.change("delete hash")?;
        let folder = self.disk.versions.entry(self.own).or_default();
        self.old_hash = folder.hash.take();
        Ok(())
    }
    fn write_new_host(&mut self) -> Outcome<()> {
        // Half written if the change does not happen.
        self.disk.versions.entry(self.own).or_default().new = Some("half");
        self.change("write host")?;
        self.disk.versions.get_mut(&self.own).unwrap().new = Some("this");
        Ok(())
    }
    fn replace_host(&mut self) -> Outcome<()> {
        self.change("rename host")?;
        let folder = self.disk.versions.get_mut(&self.own).unwrap();
        assert_eq!(folder.hash, None, "program changed under its hash");
        folder.program = folder.new.take();
        Ok(())
    }
    fn restore_host_hash(&mut self) -> Outcome<()> {
        self.change("restore hash")?;
        self.disk.versions.get_mut(&self.own).unwrap().hash = self.old_hash.take();
        Ok(())
    }
    fn write_host_hash(&mut self) -> Outcome<()> {
        self.change("write hash")?;
        self.disk.versions.get_mut(&self.own).unwrap().hash = Some("this");
        Ok(())
    }
    fn versions(&mut self) -> Outcome<Vec<Version>> {
        Ok(self.disk.versions.keys().copied().collect())
    }
    fn delete_version(&mut self, version: Version) -> Outcome<()> {
        self.change("delete version")?;
        self.disk.versions.remove(&version);
        Ok(())
    }
    fn set_up_service(&mut self) -> Outcome<()> {
        self.change("set up service")?;
        self.disk.service = true;
        self.disk.restarts = true;
        Ok(())
    }
    fn remove_service(&mut self) -> Outcome<()> {
        self.change("remove service")?;
        assert!(!self.disk.running, "removed a running service");
        self.disk.service = false;
        self.disk.restarts = false;
        Ok(())
    }
    fn remove_program_folder(&mut self) -> Outcome<()> {
        self.change("remove program folder")?;
        self.disk.program_folder = false;
        self.disk.keeper = None;
        self.disk.new_keeper = None;
        self.disk.versions.clear();
        Ok(())
    }
    fn remove_data_folder(&mut self) -> Outcome<()> {
        self.change("remove data folder")?;
        self.disk.data_folder = false;
        self.disk.state = false;
        Ok(())
    }
}

fn run(pc: &mut Pc) -> Outcome<Installed> {
    let own = pc.own;
    install(pc, own)
}

fn installed(versions: &[&str]) -> Disk {
    Disk {
        service: true,
        running: true,
        restarts: true,
        program_folder: true,
        data_folder: true,
        state: true,
        keeper: Some("old keeper"),
        new_keeper: None,
        versions: versions
            .iter()
            .map(|v| (version(v), Folder::whole("old")))
            .collect(),
    }
}

fn assert_finished(disk: &Disk, own: &str) {
    assert!(disk.service && disk.running && disk.restarts);
    assert!(!disk.state, "state.json is the keeper's to write");
    assert_eq!(disk.keeper, Some("new keeper"));
    assert_eq!(disk.versions[&version(own)], Folder::whole("this"));
    assert_eq!(disk.versions.keys().max(), Some(&version(own)));
}

#[test]
fn an_upgrade_happens_in_the_documented_order() {
    let mut pc = Pc::new(installed(&["0.1.0", "0.3.0"]), "0.2.0", Trouble::None);
    let result = run(&mut pc).unwrap();
    assert_eq!(result.not_running, None);
    assert_eq!(
        pc.changes,
        [
            "stop",
            "delete state",
            "folders",
            "write keeper",
            "stop again",
            "delete state",
            "rename keeper",
            "write host",
            "delete hash",
            "rename host",
            "write hash",
            "delete version",
            "set up service",
            "start",
        ]
    );
    assert_finished(&pc.disk, "0.2.0");
    assert!(pc.disk.versions.contains_key(&version("0.1.0")));
}

#[test]
fn a_host_already_there_is_left_alone() {
    let mut disk = installed(&[]);
    disk.versions
        .insert(version("0.2.0"), Folder::whole("this"));
    let mut pc = Pc::new(disk, "0.2.0", Trouble::None);
    run(&mut pc).unwrap();
    assert!(
        !pc.changes
            .iter()
            .any(|c| c.contains("host") || c.contains("hash"))
    );
}

/// Power fails at every point of an upgrade and of a downgrade.
#[test]
fn a_power_cut_never_leaves_it_without_a_keeper_and_a_version() {
    for start in [&["0.1.0"][..], &["0.1.0", "0.3.0"], &["0.3.0"]] {
        for cut in 1..=14 {
            let before = installed(start);
            let mut pc = Pc::new(before.clone(), "0.2.0", Trouble::PowerCut(cut));
            let _ = run(&mut pc);
            let disk = pc.disk;
            let context = format!("{start:?}, cut before change {cut}: {disk:?}");

            assert!(disk.service, "{context}");
            assert!(disk.keeper.is_some(), "{context}");
            assert!(disk.versions.values().any(Folder::usable), "{context}");
            // While state.json is there, everything it describes is as it was.
            if disk.state {
                assert_eq!(disk.keeper, before.keeper, "{context}");
                assert_eq!(disk.versions, before.versions, "{context}");
            }

            // Running the installer again from the start finishes the job.
            let mut again = Pc::new(disk, "0.2.0", Trouble::None);
            run(&mut again).unwrap();
            assert_finished(&again.disk, "0.2.0");
        }
    }
}

#[test]
fn a_failed_repair_starts_the_old_install_again() {
    for at in 1..=13 {
        let before = installed(&["0.1.0", "0.3.0"]);
        let mut pc = Pc::new(before, "0.2.0", Trouble::Error(at));
        let why = run(&mut pc).unwrap_err();
        assert!(pc.disk.running, "change {at}: {why}");
        assert!(pc.disk.restarts, "change {at}: {why}");
        assert!(pc.disk.keeper.is_some(), "change {at}: {why}");
        assert!(pc.disk.versions.values().any(Folder::usable), "change {at}");
        assert!(!pc.changes.iter().any(|c| c.starts_with("remove")));
    }
}

#[test]
fn a_failed_first_install_leaves_nothing() {
    for at in 1..=12 {
        let mut pc = Pc::new(Disk::default(), "0.2.0", Trouble::Error(at));
        run(&mut pc).unwrap_err();
        assert_eq!(pc.disk, Disk::default(), "change {at}");
    }
}

#[test]
fn a_failed_first_install_keeps_folders_that_were_there() {
    let disk = Disk {
        data_folder: true,
        ..Disk::default()
    };
    let mut pc = Pc::new(disk.clone(), "0.2.0", Trouble::Error(7));
    run(&mut pc).unwrap_err();
    assert_eq!(pc.disk, disk);
}

#[test]
fn a_service_that_will_not_start_is_reported_not_undone() {
    let mut pc = Pc::new(Disk::default(), "0.2.0", Trouble::Error(13));
    let result = run(&mut pc).unwrap();
    assert_eq!(result.not_running.as_deref(), Some("start failed"));
    assert!(pc.disk.service && !pc.disk.running);
}

#[test]
fn uninstall_stops_first_and_removes_everything() {
    let mut pc = Pc::new(installed(&["0.1.0"]), "0.1.0", Trouble::None);
    uninstall(&mut pc).unwrap();
    assert_eq!(
        pc.changes,
        [
            "stop",
            "remove service",
            "remove program folder",
            "remove data folder"
        ]
    );
    assert_eq!(pc.disk, Disk::default());
}

#[test]
fn uninstall_that_cannot_stop_changes_nothing() {
    let before = installed(&["0.1.0"]);
    let mut pc = Pc::new(before.clone(), "0.1.0", Trouble::Error(1));
    uninstall(&mut pc).unwrap_err();
    assert_eq!(pc.disk, before);
}

#[test]
fn uninstall_keeps_files_while_the_service_remains() {
    let mut pc = Pc::new(installed(&["0.1.0"]), "0.1.0", Trouble::Error(2));
    uninstall(&mut pc).unwrap_err();
    assert!(pc.disk.program_folder && pc.disk.data_folder);
    assert!(pc.disk.running && pc.disk.restarts);
}

/// Only a failure of the very last file can leave a repair without a host. The keeper then
/// downloads one.
#[test]
fn a_failed_repair_of_the_only_version_keeps_it_usable() {
    let before = installed(&["0.2.0"]);
    let mut whole = Pc::new(before.clone(), "0.2.0", Trouble::None);
    run(&mut whole).unwrap();
    // All but the last, which is starting the service.
    for (index, name) in whole.changes.iter().enumerate().rev().skip(1) {
        let mut pc = Pc::new(before.clone(), "0.2.0", Trouble::Error(index + 1));
        let why = run(&mut pc).unwrap_err();
        let usable = pc.disk.versions[&version("0.2.0")].usable();
        assert_eq!(usable, *name != "write hash", "{name}: {why}");
        assert!(pc.disk.running && pc.disk.restarts, "{name}: {why}");
    }
}

#[test]
fn a_keeper_started_during_the_install_is_stopped_and_its_state_deleted() {
    for moment in ["folders", "write keeper", "stop again"] {
        let mut pc = Pc::new(installed(&["0.1.0"]), "0.2.0", Trouble::None);
        pc.surprise = Some(moment);
        run(&mut pc).unwrap();
        assert_finished(&pc.disk, "0.2.0");
    }
}

/// The next repair turns restarts back on, even if it fails too.
#[test]
fn restarts_left_off_by_a_power_cut_are_restored() {
    let mut cut = Pc::new(installed(&["0.1.0"]), "0.2.0", Trouble::PowerCut(3));
    let _ = run(&mut cut);
    assert!(!cut.disk.restarts);
    for trouble in [Trouble::None, Trouble::Error(1), Trouble::Error(4)] {
        let mut again = Pc::new(cut.disk.clone(), "0.2.0", trouble);
        let _ = run(&mut again);
        assert!(again.disk.restarts && again.disk.running);
    }
}

#[test]
fn uninstall_tries_both_folders() {
    let mut pc = Pc::new(installed(&["0.1.0"]), "0.1.0", Trouble::Error(3));
    uninstall(&mut pc).unwrap_err();
    assert!(!pc.disk.data_folder);
}
