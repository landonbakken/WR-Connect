//! A screenshot arrives as picture and file, another picture as picture only. Without a real clipboard,
//! and only in temporary folders.

mod common;

use std::fs;
use std::path::PathBuf;

use common::folder;
use wr_connect_clipboard::picture::{Picture, Raw};
use wr_connect_clipboard::saved::Folder;
use wr_connect_clipboard::*;
use wr_connect_protocol::clipboard::Clip;

/// The host's or the client's clipboard.
#[derive(Default)]
struct Pretend {
    /// What a program has copied, and whether it is a screenshot.
    copied: Option<(Vec<u8>, bool)>,
    /// What came from the other computer, which has our mark.
    picture: Option<Vec<u8>>,
    files: Vec<PathBuf>,
    /// Only the client has these.
    local: Option<PathBuf>,
    number: u32,
}

impl Clipboard for Pretend {
    fn number(&mut self) -> u32 {
        self.number
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        let found = match &self.copied {
            Some((png, false)) => Raw::from_png(png),
            Some((png, true)) => match Raw::from_png(png) {
                Found::Picture(raw) => Found::Screenshot(raw),
                other => other,
            },
            None => Found::Ours,
        };
        Ok((found, self.number))
    }

    fn write(&mut self, content: &Content, _: u32) -> Result<u32, Busy> {
        let (picture, files) = match content {
            Content::Picture(picture) => (picture, Vec::new()),
            Content::Screenshot(picture, saved) => (picture, saved.paths()),
            _ => panic!("only pictures were copied"),
        };
        (self.copied, self.files) = (None, files);
        self.picture = Some(picture.png.clone());
        self.number += 1;
        Ok(self.number)
    }

    fn folder(&mut self) -> Option<Folder> {
        self.local.as_deref().map(Folder::new)
    }

    fn screenshot_name(&mut self) -> Option<fn() -> String> {
        fn name() -> String {
            "Screenshot.png".into()
        }
        self.local.is_some().then_some(name)
    }
}

/// Does everything that there is to do on one side, and gives what it sends to the other.
fn turn(exchange: &mut Exchange, clipboard: &mut Pretend) -> Vec<Clip> {
    let mut sent = Vec::new();
    let mut tell = |say| {
        if let Say::Send { clip, .. } = say {
            sent.push(clip);
        }
    };
    exchange.look(clipboard, &mut tell);
    while let Some(job) = exchange.job() {
        exchange.done(job.run(), &mut tell);
    }
    exchange.look(clipboard, &mut tell);
    for _ in 0..100 {
        exchange.next(1, &mut tell);
    }
    sent
}

fn png() -> Vec<u8> {
    let pixels: Vec<u8> = (0..64 * 64 * 4)
        .map(|at| (at * 7 % 251) as u8 | 1)
        .collect();
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 64, 64);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    png
}

#[test]
fn only_a_screenshot_arrives_as_a_file_too_and_does_not_go_back() {
    for is_screenshot in [true, false] {
        let local = folder("screenshot");
        let mut host = Pretend::default();
        let mut client = Pretend {
            local: Some(local),
            ..Pretend::default()
        };
        let mut there = Exchange::new(&mut host);
        let mut here = Exchange::new(&mut client);
        (host.copied, host.number) = (Some((png(), is_screenshot)), 1);
        for clip in turn(&mut there, &mut host) {
            here.heard(clip, &mut |_| {});
        }
        let back = turn(&mut here, &mut client);
        // Only the word that something may be on this clipboard, which every new connection says.
        assert!(back.iter().all(|clip| *clip == Clip::Changed));

        assert!(client.picture == Some(png()));
        assert_eq!(client.files.len(), usize::from(is_screenshot));
        if let Some(file) = client.files.first() {
            assert!(fs::read(file).unwrap() == png());
            assert!(Picture::open(fs::read(file).unwrap()).is_ok());
        }

        // Another program puts the picture back without our mark.
        (client.copied, client.number) = (Some((png(), false)), client.number + 1);
        assert!(turn(&mut here, &mut client).is_empty());
    }
}
