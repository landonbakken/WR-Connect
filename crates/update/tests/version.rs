use wr_connect_update::{VERSION, Version};

#[test]
fn plain_versions_survive_a_round_trip() {
    for text in ["0.1.0", "1.2.3", "10.20.30", "4294967295.0.0"] {
        assert_eq!(text.parse::<Version>().unwrap().to_string(), text);
        let json = format!("\"{text}\"");
        let version: Version = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&version).unwrap(), json);
    }
    assert_eq!(VERSION.to_string(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn anything_else_is_refused() {
    for text in [
        "",
        ".",
        "..",
        "1",
        "1.2",
        "1.2.3.4",
        "1.2.3.",
        "v1.2.3",
        "01.2.3",
        "+1.2.3",
        "-1.2.3",
        " 1.2.3",
        "1.2.3-beta",
        "1.2.3+4",
        "1.2.x",
        "4294967296.0.0",
        "../../x",
        "1.2.٣",
    ] {
        assert!(text.parse::<Version>().is_err(), "{text}");
    }
    assert!(serde_json::from_str::<Version>("1.2").is_err());
}

#[test]
fn numbers_are_compared_as_numbers() {
    let version = |text: &str| text.parse::<Version>().unwrap();
    assert!(version("0.10.0") > version("0.9.9"));
    assert!(version("1.0.0") > version("0.99.99"));
}
