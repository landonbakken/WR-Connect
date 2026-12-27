//! Small copies that arrive as real files, and the folder where those are. Without a real clipboard, and
//! only in temporary folders.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{Pair, folder, large};
use wr_connect_clipboard::saved::{Folder, delete};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The folders of all copies there.
fn copies(local: &Path) -> Vec<PathBuf> {
    let folders = fs::read_dir(local.join("WR-Connect/Copied"));
    let folders = folders.into_iter().flatten();
    folders.map(|folder| folder.unwrap().path()).collect()
}

#[test]
fn a_small_copy_arrives_as_real_files() {
    let (from, local) = (folder("small-from"), folder("small-to"));
    fs::create_dir_all(from.join("folder/empty")).unwrap();
    fs::write(from.join("folder/some"), vec![7; 100_000]).unwrap();
    fs::write(from.join("folder/nothing"), "").unwrap();
    fs::write(from.join("small.txt"), "small").unwrap();
    let pair = Pair::with_folder(&local);
    pair.here
        .copy(&[from.join("small.txt"), from.join("folder")]);
    pair.wait(|| !pair.there.saved().is_empty());
    let saved = pair.there.saved();
    let names: Vec<_> = saved.iter().map(|path| path.file_name().unwrap()).collect();
    assert_eq!(names, ["small.txt", "folder"]);
    let to = saved[0].parent().unwrap();
    assert!(to.join("folder/empty").is_dir());
    for path in ["small.txt", "folder/some", "folder/nothing"] {
        let same = fs::read(from.join(path)).unwrap() == fs::read(to.join(path)).unwrap();
        assert!(same, "{path}");
        let time = |folder: &Path| fs::metadata(folder.join(path)).unwrap().modified().unwrap();
        let apart = time(&from).duration_since(time(to)).unwrap_or_default();
        assert!(apart < Duration::from_secs(1), "{path}");
    }

    // Another program puts them back without our mark. That does not go back, or it would arrive as files
    // that can be pasted here.
    pair.there.copy(&saved);
    std::thread::sleep(Duration::from_millis(500));
    assert!(pair.here.saved().is_empty() && !pair.here.has_files());

    pair.disconnect();
    std::thread::sleep(Duration::from_millis(300));
    assert!(saved.iter().all(|path| path.exists()));
}

/// It is just small enough to be sent at once, and stops in the middle because nothing takes it on.
#[test]
fn a_copy_that_is_replaced_midway_leaves_nothing() {
    for copied_here in [true, false] {
        let (from, local) = (folder("midway-from"), folder("midway-to"));
        let file = from.join("file");
        fs::write(&file, &large()[..900_000]).unwrap();
        let pair = Pair::with_folder(&local);
        pair.hold_files_after(20);
        pair.here.copy(&[file]);
        pair.wait(|| copies(&local).len() == 1);
        match copied_here {
            true => pair.here.copy(&[]),
            false => pair.there.copy(&[]),
        }
        pair.wait(|| copies(&local).is_empty());
        // Longer than it takes until they are offered as virtual files instead.
        std::thread::sleep(Duration::from_millis(3300));
        assert!(pair.there.saved().is_empty() && !pair.there.has_files());
    }
}

#[test]
fn a_copy_that_takes_too_long_can_still_be_pasted() {
    let (from, local) = (folder("slow-from"), folder("slow-to"));
    let file = from.join("file");
    fs::write(&file, &large()[..900_000]).unwrap();
    let pair = Pair::with_folder(&local);
    pair.hold_files_after(20);
    pair.here.copy(&[file]);
    pair.wait(|| pair.there.has_files());
    pair.wait(|| copies(&local).is_empty());
    assert!(pair.there.saved().is_empty());
}

#[test]
fn only_old_copies_are_deleted() {
    let local = folder("old");
    let all = Folder::new(&local);
    let mut saved = all.start([0]).unwrap();
    saved.add_file("new").unwrap();
    saved.keep();
    let new = copies(&local);
    let now = SystemTime::now();
    let now_ms = now.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;

    let ours = local.join("WR-Connect").join("Copied");
    let old = |days: u64| ours.join(format!("{}-1", now_ms - days * DAY_MS));
    let (gone, used, recent) = (old(8), old(9), old(6));
    let (named, outside) = (ours.join("notes"), local.join("outside"));
    for folder in [&gone, &used, &recent, &named, &outside] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("file"), "x").unwrap();
    }
    let plain_file = old(10);
    fs::write(&plain_file, "x").unwrap();
    link(&gone.join("link"), &outside);
    let linked = old(11);
    link(&linked, &outside);

    delete(all.surplus(now), &[used.join("file")]);
    assert!(!gone.exists());
    for kept in [&used, &recent, &named, &outside, &linked, &new[0]] {
        assert!(kept.read_dir().unwrap().count() == 1);
    }
    assert!(plain_file.exists());

    // And nothing at all where the folder itself is a link.
    let elsewhere = folder("old-elsewhere");
    link(&elsewhere.join("WR-Connect"), &local.join("WR-Connect"));
    let all = Folder::new(&elsewhere);
    assert!(all.surplus(now).is_empty() && all.start([0]).is_err());
}

#[test]
fn the_oldest_copies_make_room() {
    let local = folder("room");
    let all = Folder::new(&local);
    // 400 MB each, as far as their names say.
    let sizes = [400 << 20];
    let copies = [(); 4].map(|()| {
        let mut saved = all.start(sizes).unwrap();
        saved.add_file("file").unwrap();
        saved.keep();
        saved.paths().remove(0)
    });
    // The oldest one is on the clipboard.
    delete(all.surplus(SystemTime::now()), &copies[..1]);
    let left = copies.map(|file| file.exists());
    assert_eq!(left, [true, false, true, true]);
}

/// A junction needs no special rights on Windows.
fn link(from: &Path, to: &Path) {
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("cmd");
        let made = command.args(["/c", "mklink", "/J"]).args([from, to]);
        assert!(made.output().unwrap().status.success());
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(to, from).unwrap();
}

#[cfg(windows)]
#[test]
fn only_the_user_can_read_the_folder() {
    let local = folder("private");
    let mut saved = Folder::new(&local).start([0]).unwrap();
    saved.add_file("file").unwrap();
    let file = saved.paths().remove(0);
    let list = std::process::Command::new("icacls").arg(&file).output();
    let list = String::from_utf8_lossy(&list.unwrap().stdout).into_owned();
    // This user and Windows itself, each once.
    assert_eq!(list.matches("(F)").count(), 2, "{list}");
    assert_eq!(list.matches(":(").count(), 2, "{list}");
}
