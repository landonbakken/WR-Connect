//! The newest-picture slot, and the window drawn in memory with SDL's dummy video driver.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wr_connect_client::picture::Picture;
use wr_connect_client::window::{OwnedPicture, PictureSender, slot};

/// A picture of one colour, with `gap` unused bytes after every row.
struct Flat {
    width: u32,
    height: u32,
    gap: usize,
    planes: [Vec<u8>; 3],
}

impl Flat {
    fn new(width: u32, height: u32, gap: usize, colour: [u8; 3]) -> Self {
        let plane = |value, w: u32, h: u32| {
            let row = [vec![value; w as usize], vec![255; gap]].concat();
            row.repeat(h as usize)
        };
        let (w, h) = (width.div_ceil(2), height.div_ceil(2));
        Self {
            width,
            height,
            gap,
            planes: [
                plane(colour[0], width, height),
                plane(colour[1], w, h),
                plane(colour[2], w, h),
            ],
        }
    }

    fn picture(&self) -> Picture<'_> {
        Picture {
            width: self.width,
            height: self.height,
            y: &self.planes[0],
            u: &self.planes[1],
            v: &self.planes[2],
            y_stride: self.width as usize + self.gap,
            uv_stride: self.width.div_ceil(2) as usize + self.gap,
        }
    }

    fn send(&self, to: &mut PictureSender) {
        to.send(&self.picture());
    }
}

fn counted() -> (Arc<AtomicUsize>, impl Fn() -> bool + Send + 'static) {
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    (wakes, move || {
        count.fetch_add(1, Ordering::SeqCst);
        true
    })
}

#[test]
fn the_slot_keeps_only_the_newest_picture() {
    let (wakes, wake) = counted();
    let (mut sender, mut receiver) = slot(wake);
    let mut held = OwnedPicture::default();
    assert!(held.picture().is_none());
    assert!(!receiver.take(&mut held));

    for value in [1, 2, 3] {
        Flat::new(5, 3, 7, [value, value + 1, value + 2]).send(&mut sender);
    }
    // One wake for the three, until the receiver looks.
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert!(receiver.take(&mut held));
    let got = held.picture().unwrap();
    assert_eq!((got.width, got.height), (5, 3));
    // The gaps are gone, and odd sizes round the colour planes up.
    assert_eq!((got.y_stride, got.uv_stride), (5, 3));
    assert_eq!(got.y, [3; 15]);
    assert_eq!(got.u, [4; 6]);
    assert_eq!(got.v, [5; 6]);
    assert!(!receiver.take(&mut held));

    Flat::new(4, 2, 0, [9, 9, 9]).send(&mut sender);
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert!(receiver.take(&mut held));
    assert_eq!(held.picture().unwrap().y, [9; 8]);
}

// One test, because SDL must stay on the thread that started it.
