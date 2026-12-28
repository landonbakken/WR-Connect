//! What the host reads of the keeper's files, in a folder of the test's own.
#![cfg(windows)]

use std::fs;
use std::path::Path;

use wr_connect_host::roles::watch::keeper_news;
use wr_connect_keeper::log::Log;
use wr_connect_update::status::CheckResult;

#[test]
fn a_rolled_back_version_and_the_last_check() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("keeper-news");
    let _ = fs::remove_dir_all(&folder);
    let (data, programs) = (folder.join("data"), folder.join("programs"));
    fs::create_dir_all(data.join("logs")).unwrap();
    fs::create_dir_all(&programs).unwrap();
    let read = || keeper_news(&data, &programs);
    assert_eq!(read(), None);

    let state = r#"{"format":1,"current":"0.1.6","previous":"0.1.7","proven":"0.1.6","attempts":1,
        "last_failure":null,"rolled_back":{"version":"0.1.7","reason":"No C:\\a b\\c.dll here."}}"#;
    fs::write(data.join("state.json"), state).unwrap();
    let news = read().unwrap();
    assert_eq!(news.rolled_back.unwrap().reason, "No a file here.");
    assert_eq!((news.installing, news.last_check), (false, None));

    // As the keeper writes it, and more than is read at once.
    let log = Log::new(&data.join("logs"));
    for _ in 0..300 {
        log.write("Version 0.1.6 failed: It ended by itself with code 0x1. It is started again.");
    }
    log.write("The update check failed. The update server could not be reached (error 12007).");
    log.write("Version 0.1.6 works.");
    fs::write(programs.join("wr-connect-host.exe.new"), "").unwrap();
    let news = read().unwrap();
    assert!(news.installing);
    let why = "The update server could not be reached (error 12007).";
    assert_eq!(news.last_check, Some(CheckResult::Failed(why.into())));

    // Nothing in the log can keep the rest from being read.
    fs::write(
        data.join("logs").join("keeper.log"),
        [0xC2, 0xA0, b'\\', b'\n'].repeat(9000),
    )
    .unwrap();
    let news = read().unwrap();
    assert!(news.rolled_back.is_some() && news.last_check.is_none());
    fs::write(data.join("state.json"), "{}").unwrap();
    assert_eq!(read(), None);
    fs::remove_dir_all(folder).unwrap();
}
