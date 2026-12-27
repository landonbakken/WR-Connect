//! Two pretend computers that are connected and share pretend clipboards, with real files in a
//! temporary folder.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_clipboard::files::Remote;
use wr_connect_clipboard::saved::Folder;
use wr_connect_clipboard::{Busy, Clipboard, Content, Found, Order, Say, run};
use wr_connect_protocol::clipboard::Clip;
use wr_connect_protocol::files::Transfer;

const LIMIT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct State {
    copied: Vec<PathBuf>,
    pasted: Option<Remote>,
    /// Real files.
    saved: Vec<PathBuf>,
    /// Where those go. Without it there are none.
    local: Option<PathBuf>,
    number: u32,
}

#[derive(Clone, Default)]
pub struct Pretend(Arc<Mutex<State>>);

impl Pretend {
    /// Copies nothing if there are no paths.
    pub fn copy(&self, paths: &[PathBuf]) {
        let mut state = self.0.lock().unwrap();
        state.copied = paths.to_vec();
        (state.pasted, state.saved) = (None, Vec::new());
        state.number += 1;
    }

    pub fn saved(&self) -> Vec<PathBuf> {
        self.0.lock().unwrap().saved.clone()
    }

    /// Whether there are virtual ones.
    pub fn has_files(&self) -> bool {
        self.0.lock().unwrap().pasted.is_some()
    }
}

impl Clipboard for Pretend {
    fn number(&mut self) -> u32 {
        self.0.lock().unwrap().number
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        let state = self.0.lock().unwrap();
        let found = match state.copied.is_empty() {
            true => Found::Nothing,
            false => Found::Files(state.copied.clone()),
        };
        Ok((found, state.number))
    }

    fn write(&mut self, content: &Content, _: u32) -> Result<u32, Busy> {
        let mut state = self.0.lock().unwrap();
        state.number += 1;
        if let Content::Files(remote) = content {
            state.pasted = Some(remote.clone());
        }
        if let Content::Saved(saved) = content {
            state.saved = saved.paths();
        }
        Ok(state.number)
    }

    fn clear(&mut self, _: u32) -> Option<u32> {
        let mut state = self.0.lock().unwrap();
        state.number += 1;
        state.pasted = None;
        Some(state.number)
    }

    fn folder(&mut self) -> Option<Folder> {
        let state = self.0.lock().unwrap();
        state.local.as_deref().map(Folder::new)
    }
}

/// Where files are copied, and the other computer.
pub struct Pair {
    pub here: Pretend,
    pub there: Pretend,
    orders: [Sender<Order>; 2],
    /// How many more pieces of files get through.
    pieces: Arc<AtomicUsize>,
}

impl Pair {
    pub fn new() -> Self {
        Self::start(None)
    }

    /// Small copies arrive as real files below this one.
    pub fn with_folder(local: &Path) -> Self {
        Self::start(Some(local.into()))
    }

    fn start(local: Option<PathBuf>) -> Self {
        let (to_here, here_hears) = channel();
        let (to_there, there_hears) = channel();
        let (here, there) = (Pretend::default(), Pretend::default());
        there.0.lock().unwrap().local = local;
        let pieces = Arc::new(AtomicUsize::new(usize::MAX));
        for (mut clipboard, own, other, orders) in [
            (here.clone(), &to_here, &to_there, here_hears),
            (there.clone(), &to_there, &to_here, there_hears),
        ] {
            for order in [Order::Begin, Order::Next(0)] {
                own.send(order).unwrap();
            }
            let (own, other) = (own.clone(), other.clone());
            let pieces = pieces.clone();
            thread::spawn(move || {
                let tell = |said| {
                    if let Say::Send { clip, .. } = said {
                        let is_piece = matches!(
                            clip,
                            Clip::File(Transfer::Data { .. } | Transfer::Done { .. })
                        );
                        let less = |left: usize| left.checked_sub(1);
                        let order = Ordering::Relaxed;
                        if !is_piece || pieces.try_update(order, order, less).is_ok() {
                            let _ = other.send(Order::Heard(clip));
                        }
                        let _ = own.send(Order::Next(0));
                    }
                };
                run(orders, &mut clipboard, tell, |_| {});
            });
        }
        // Until both have looked at what was there before.
        thread::sleep(Duration::from_millis(300));
        let orders = [to_here, to_there];
        Self {
            here,
            there,
            orders,
            pieces,
        }
    }

    /// All pieces of files after so many are lost, and that they were all.
    pub fn hold_files_after(&self, pieces: usize) {
        self.pieces.store(pieces, Ordering::Relaxed);
    }

    /// Copies these and waits until they can be pasted on the other side.
    pub fn offer(&self, paths: &[PathBuf]) -> Remote {
        self.there.0.lock().unwrap().pasted = None;
        self.here.copy(paths);
        let mut remote = None;
        self.wait(|| {
            remote = self.there.0.lock().unwrap().pasted.clone();
            remote.is_some()
        });
        remote.unwrap()
    }

    pub fn can_paste(&self) -> bool {
        self.there.0.lock().unwrap().pasted.is_some()
    }

    pub fn wait(&self, mut until: impl FnMut() -> bool) {
        let end = Instant::now() + LIMIT;
        while !until() {
            assert!(Instant::now() < end, "it did not happen");
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn disconnect(&self) {
        for orders in &self.orders {
            orders.send(Order::End).unwrap();
        }
    }
}

/// A folder of this test's own, which is empty.
pub fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("files-{name}"));
    // With the separators of this system only, as Windows' own programs want them.
    let folder: PathBuf = folder.components().collect();
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

/// Larger than what is on the way at once.
pub fn large() -> Vec<u8> {
    (0..5_000_000u32).map(|i| (i ^ (i >> 8)) as u8).collect()
}
