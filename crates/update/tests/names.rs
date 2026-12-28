use std::path::Path;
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
}

#[test]
fn title_has_the_name_and_version() {
    let expected = format!("WR-Connect host {}", env!("CARGO_PKG_VERSION"));
    assert!(title("host").starts_with(&expected));
}
