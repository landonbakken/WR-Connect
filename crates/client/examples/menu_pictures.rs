//! Draws every screen of the menu, and the menu of a session, in memory, and saves them as PNG files in the folder that is
//! named. Nothing is shown on the display, and the user's own settings and key are not read.

use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sdl3::sys::surface::SDL_SavePNG;
use wr_connect_client::attempt::Waiting;
use wr_connect_client::connect::{NOT_FOUND, save_key};
use wr_connect_client::guest::Why;
use wr_connect_client::menu::{Menu, SIZE, Screen, TITLE, Wish};
use wr_connect_client::picture::Picture;
use wr_connect_client::session::{End, SESSION_SIZE};
use wr_connect_client::session_menu::{Entry, Look};
use wr_connect_client::ui::Ui;
use wr_connect_client::window::Window;
use wr_connect_net::NotConnected;
use wr_connect_protocol::handshake::{HostKey, Refused};

fn main() -> Result<(), String> {
    let to = PathBuf::from(std::env::args_os().nth(1).ok_or("Name a folder.")?);
    let user = to.join("made-up-user");
    fs::create_dir_all(&user).map_err(|e| e.to_string())?;
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    let sdl = sdl3::init().map_err(|e| e.to_string())?;
    let mut window = Window::open(&sdl, TITLE, (480, 420))?;
    let key = HostKey::from_random([7; 32]);

    for scale in [1.0, 2.0] {
        window.pretend_scale(scale);
        window.show(TITLE, ((SIZE.0 * scale) as u32, (SIZE.1 * scale) as u32));
        let mut save = |name: &str, menu: &mut Menu| {
            let name = format!("{name}-{}.png", scale * 100.0);
            picture(&mut window, menu, &to.join(name))
        };
        let _ = fs::remove_file(user.join("client.txt"));
        let _ = fs::remove_file(user.join("host.key"));

        let mut first = Menu::new(Some(user.clone()));
        save("first-start", &mut first)?;
        first.grant(Wish::ChangeHost, || true);
        save("address", &mut first)?;
        first.address = "my-pc".into();
        first.key = key.to_text().replacen('0', "1", 1);
        first.grant(Wish::Connect, || true);
        save("first-start-bad-key", &mut first)?;

        save_key(&user.join("host.key"), &key)?;
        save(
            "first-start-with-key-file",
            &mut Menu::new(Some(user.clone())),
        )?;

        fs::write(user.join("client.txt"), "host=127.0.0.1:9").map_err(|e| e.to_string())?;
        let mut menu = Menu::new(Some(user.clone()));
        save("ready", &mut menu)?;
        menu.grant(Wish::Connect, || true);
        save("connecting", &mut menu)?;
        menu.waiting = Some(Waiting::InUse);
        save("updating-host", &mut menu)?;
        menu.grant(Wish::Back, || true);
        menu.grant(Wish::ChangeHost, || true);
        save("change-host", &mut menu)?;
        menu.grant(Wish::Settings, || true);
        save("settings", &mut menu)?;
        menu.screen = Screen::InUse("Anna".into());
        save("in-use", &mut menu)?;

        let address = ([192, 0, 2, 1], 47850).into();
        let failures = [
            ("not-found", NOT_FOUND.into()),
            ("no-answer", NotConnected::Unreachable(address).to_string()),
            ("wrong-key", Refused::WrongKey.to_string()),
            (
                "lost",
                End::Lost("The other computer ended the connection.".into())
                    .in_words()
                    .unwrap_or_default(),
            ),
            (
                "taken-over",
                End::TakenOver("Ben".into()).in_words().unwrap_or_default(),
            ),
        ];
        for (name, why) in failures {
            let fix = (name == "wrong-key").then_some(Wish::ChangeHost);
            menu.screen = Screen::Failed { why, fix };
            save(name, &mut menu)?;
        }
        menu.grant(Wish::NewInvite, || true);
        save("new-invite", &mut menu)?;
        menu.secret = "made up".into();
        menu.grant(Wish::CopyInvite, || true);
        save("new-invite-bad-key", &mut menu)?;
        menu.copied(true);
        save("invite-copied", &mut menu)?;
        menu.grant(Wish::Invite, || true);
        save("invite", &mut menu)?;
        menu.secret = "wrc1-made-up".into();
        menu.grant(Wish::Connect, || true);
        save("invite-not-complete", &mut menu)?;
        menu.screen = Screen::Replace;
        save("invite-replaces", &mut menu)?;
        let (why, fix) = (Why::Key.to_string(), Some(Wish::Invite));
        menu.screen = Screen::Failed { why, fix };
        save("invite-used", &mut menu)?;
        fs::write(user.join("client.txt"), "host=100.64.0.1\ninvited=on")
            .map_err(|e| e.to_string())?;
        let mut guest = Menu::new(Some(user.clone()));
        save("ready-guest", &mut guest)?;
        guest.grant(Wish::Connect, || true);
        save("connecting-guest", &mut guest)?;
        let name = format!("session-menu-{}.png", scale * 100.0);
        session_menu(&mut window, scale, &to.join(name))?;
    }
    fs::remove_dir_all(user).map_err(|e| e.to_string())
}

/// Over a plain picture, with the statistics on.
fn session_menu(window: &mut Window, scale: f32, file: &Path) -> Result<(), String> {
    let (width, height) = SESSION_SIZE;
    window.show(
        TITLE,
        (
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        ),
    );
    let mut pictures = window.clear()?;
    let half = (width * height / 4) as usize;
    pictures.send(&Picture {
        width,
        height,
        y: &vec![120; half * 4],
        u: &vec![150; half],
        v: &vec![110; half],
        y_stride: width as usize,
        uv_stride: width as usize / 2,
    });
    while window.shown() == 0 {
        window.wait(Duration::from_secs(1))?;
    }
    let mut menu = window.take_menu()?;
    menu.open(window);
    for _ in 0..3 {
        std::thread::sleep(
            menu.rest()
                .unwrap_or_default()
                .min(Duration::from_millis(20)),
        );
        menu.draw(window, |entry| Look {
            ticked: entry == Entry::Statistics,
            enabled: entry != Entry::GameMouse,
        })?;
    }
    save_picture(window, file)?;
    window.keep_menu(menu);
    window.clear().map(drop)
}

fn picture(window: &mut Window, menu: &mut Menu, file: &Path) -> Result<(), String> {
    let mut ui = Ui::new(window);
    // What has the keyboard shows only in the second one.
    for _ in 0..3 {
        ui.draw(window, |ui| {
            menu.show(ui);
        })?;
    }
    save_picture(window, file)
}

fn save_picture(window: &mut Window, file: &Path) -> Result<(), String> {
    let file = CString::new(file.to_string_lossy().as_ref()).map_err(|e| e.to_string())?;
    let pixels = window.read_back()?;
    // SAFETY: the picture and the name are alive during the call.
    match unsafe { SDL_SavePNG(pixels.raw(), file.as_ptr()) } {
        true => Ok(()),
        false => Err(format!("Could not save a picture: {}", sdl3::get_error())),
    }
}
