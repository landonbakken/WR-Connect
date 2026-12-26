//! A decoder that cannot keep up, over 127.0.0.1. It takes real time, because what it measures is
//! how long frames keep waiting.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use wr_connect_client::connect::connect;
use wr_connect_client::decode::Decoder;
use wr_connect_client::picture::Picture;
use wr_connect_client::session::decode_frames;
use wr_connect_client::stats::Stats;
use wr_connect_client::window::slot;
use wr_connect_net::{Host, HostEvent};
use wr_connect_protocol::messages::ClientControl;

mod common;
use common::{ANY, clip, frame, key};

/// Takes a while over each frame while told to, and tells which frames it was given. Every
/// picture is the same.
struct Slow<'a>(&'a AtomicBool, Sender<Vec<u8>>);

impl Decoder for Slow<'_> {
    fn decode(&mut self, data: &[u8]) -> Result<Picture<'_>, String> {
        if self.0.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(45));
        }
        let _ = self.1.send(data.to_vec());
        Ok(Picture {
            width: 2,
            height: 2,
            y: &[0; 4],
            u: &[0],
            v: &[0],
            y_stride: 2,
            uv_stride: 1,
        })
    }
}

#[test]
fn a_backlog_skips_to_a_keyframe_that_it_asks_for() {
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    let connected = connect(&[host.address()], &key(), false).unwrap();
    let (client, video) = (connected.client, connected.video);
    let stats = Stats::new(std::time::Instant::now());
    let (tell, decoded) = mpsc::channel();
    let (pictures, _window) = slot(|| true);
    let clip = clip();
    let slow = &AtomicBool::new(true);
    thread::scope(|scope| {
        let stats = &stats;
        scope.spawn(move || decode_frames(video, Slow(slow, tell), pictures, stats));
        while !matches!(events.wait().unwrap(), HostEvent::Connected) {}

        // Frames come a little faster than they are decoded, until it gives up on them.
        let request = std::mem::discriminant(&HostEvent::Control(ClientControl::KeyframeRequest));
        let mut id = 0;
        'sending: loop {
            assert!(id < 100, "no keyframe was asked for");
            let data = &clip[usize::from(id > 0)];
            host.send_frame(frame(id, id == 0, 0, data));
            id += 1;
            thread::sleep(Duration::from_millis(30));
            // Ends with the event that says the frame went.
            loop {
                let event = events.wait().unwrap();
                if std::mem::discriminant(&event) == request {
                    break 'sending;
                }
                if matches!(event, HostEvent::FrameSent { .. }) {
                    break;
                }
            }
        }
        // Time to throw away what was waiting.
        thread::sleep(Duration::from_millis(500));
        let before = decoded.try_iter().count();
        assert!((before as u32) < id, "nothing was skipped");
        slow.store(false, Ordering::Relaxed);

        for (data, keyframe) in [(&clip[6], true), (&clip[7], false), (&clip[8], false)] {
            host.send_frame(frame(id, keyframe, 0, data));
            id += 1;
            let wait = Duration::from_secs(5);
            let next = decoded.recv_timeout(wait).expect("nothing was decoded");
            assert!(next == *data, "another frame was decoded");
        }
        drop(client);
    });
}
