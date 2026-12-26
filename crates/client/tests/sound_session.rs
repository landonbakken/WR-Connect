//! Sessions with sound over 127.0.0.1, with SDL's dummy drivers, which show and play nothing.

use std::net::{Ipv4Addr, SocketAddr};
use std::thread;
use std::time::Duration;

use sdl3::event::Event;
use wr_connect_client::connect::connect;
use wr_connect_client::session::{End, Options, run};
use wr_connect_client::sound;
use wr_connect_net::{Host, HostEvent};
use wr_connect_protocol::handshake::HostKey;
use wr_connect_protocol::sound::{PACKET_US, PACKET_VALUES, Packet};
use wr_connect_sound::Encoder;

/// A session that gets half a second of sound, and then `ends`.
fn session(sdl: &sdl3::Sdl, ends: impl FnOnce(Host) + Send + 'static) -> End {
    let key = || HostKey::from_random([7; 32]);
    let any = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let (host, mut events) = Host::listen(any, key()).unwrap();
    let address = host.address();
    let script = thread::spawn(move || {
        while !matches!(events.wait(), Some(HostEvent::Connected)) {}
        let mut encoder = Encoder::new(128).unwrap();
        for number in 0..50 {
            host.send_sound(Packet {
                number,
                captured_us: u64::from(number) * PACKET_US,
                data: Some(encoder.encode(&[0.0; PACKET_VALUES]).unwrap()),
            });
            thread::sleep(Duration::from_millis(10));
        }
        ends(host);
    });
    let options = Options {
        view_only: true,
        immersive: false,
        immersive_changed: &mut |_| {},
        stats: None,
    };
    let end = run(sdl, connect(&[address], &key(), false).unwrap(), options).unwrap();
    script.join().unwrap();
    end
}

// One test, because SDL must stay on the thread that started it.
#[test]
fn sound_never_holds_up_the_end_of_a_session() {
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    sdl3::hint::set("SDL_AUDIO_DRIVER", "dummy");
    let sdl = sdl3::init().unwrap();
    assert!(sound::start(&sdl).is_some());
    assert!(matches!(session(&sdl, drop), End::Lost(_)));
    let window = sdl.event().unwrap().event_sender();
    let close = move |_| window.push_event(Event::Quit { timestamp: 0 }).unwrap();
    assert_eq!(session(&sdl, close), End::Closed);

    // As on a computer where sound does not work.
    sdl3::hint::set("SDL_AUDIO_DRIVER", "none");
    assert!(sound::start(&sdl).is_none());
    assert!(matches!(session(&sdl, drop), End::Lost(_)));
}
