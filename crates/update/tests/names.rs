use std::path::Path;
use wr_connect_update::client::{
    ASK_KEY_WORD, CONNECT_WORD, Trial, Tried, UPDATE_WORD, UPDATED_WORD,
};
use wr_connect_update::layout::{ClientLayout, Layout, SERVICE_NAME};
use wr_connect_update::source::{MANIFEST_FILE, latest_url, package_url};
use wr_connect_update::{VERSION, Version, title};

#[test]
fn update_addresses() {
    assert_eq!(
        latest_url(MANIFEST_FILE).unwrap(),
        "https://github.com/landonbakken/WR-Connect/releases/latest/download/release-manifest.json"
    );
    let version = Version {
        major: 1,
        minor: 2,
        patch: 3,
    };
    assert_eq!(
        package_url(version, "a.exe").unwrap(),
        "https://github.com/landonbakken/WR-Connect/releases/download/v1.2.3/a.exe"
    );
}

#[test]
fn install_folders() {
    assert_eq!(SERVICE_NAME, "WR-Connect");
    let (programs, data) = (Path::new("programs"), Path::new("data"));
    let layout = Layout::new(programs, data);
    let ours = programs.join("WR-Connect");
    assert_eq!(layout.keeper_exe(), ours.join("wr-connect-keeper.exe"));
    assert_eq!(
        layout.new_keeper_exe(),
        ours.join("wr-connect-keeper.exe.new")
    );
    assert_eq!(
        layout.host_exe(VERSION),
        ours.join("versions")
            .join(env!("CARGO_PKG_VERSION"))
            .join("wr-connect-host.exe")
    );
    assert_eq!(
        layout.state_file(),
        data.join("WR-Connect").join("state.json")
    );
}

#[test]
fn client_folders() {
    let local = Path::new("local");
    let layout = ClientLayout::new(local);
    // Not `local\\WR-Connect`, which holds the settings and the host key.
    let ours = local.join("Programs").join("WR-Connect");
    assert_eq!(layout.starter_exe(), ours.join("WR-Connect.exe"));
    assert_eq!(
        layout.client_exe(VERSION),
        ours.join("versions")
            .join(env!("CARGO_PKG_VERSION"))
            .join("wr-connect-client.exe")
    );
    // An installed starter reads these.
    assert_eq!(layout.current_file(), ours.join("current.txt"));
    assert_eq!(layout.trial_file(), ours.join("trial.txt"));
    assert_eq!(layout.refused_file(), ours.join("refused.txt"));
    assert_eq!(layout.tried_file(), ours.join("tried.txt"));
    let setup = ours.join("update").join("WR-Connect-Setup.exe");
    assert_eq!(layout.update_exe(), setup);
}

#[test]
fn a_trial_is_two_versions_and_a_number() {
    let text = "0.1.8 0.1.7 2";
    let trial: Trial = text.parse().unwrap();
    assert_eq!((trial.version.patch, trial.previous.patch), (8, 7));
    assert_eq!((trial.tries, trial.to_string().as_str()), (2, text));
    for bad in [
        "",
        "0.1.8",
        "0.1.8 0.1.7",
        "0.1.8 0.1.7 x",
        "0.1.8 0.1.7 2 3",
        "0.1.8  0.1.7 2",
    ] {
        assert!(bad.parse::<Trial>().is_err(), "{bad}");
    }
}

#[test]
fn a_cut_off_setup_is_a_version_and_a_number() {
    let tried: Tried = "0.1.8 2".parse().unwrap();
    assert_eq!((tried.version.patch, tried.times), (8, 2));
    assert_eq!(tried.to_string(), "0.1.8 2");
    for bad in ["", "0.1.8", "0.1.8 x", "0.1.8 1 2", "x 1"] {
        assert!(bad.parse::<Tried>().is_err(), "{bad}");
    }
}

#[test]
fn the_words_between_versions_stay_the_same() {
    assert_eq!(
        [UPDATE_WORD, UPDATED_WORD, CONNECT_WORD, ASK_KEY_WORD],
        ["--update", "--updated", "--menu-connect", "--menu-ask-key"]
    );
}

#[test]
fn title_has_the_name_and_version() {
    let expected = format!("WR-Connect host {}", env!("CARGO_PKG_VERSION"));
    assert!(title("host").starts_with(&expected));
}
