use serde_json::json;
use std::path::Path;
use wr_connect_update::layout::Layout;
use wr_connect_update::state::{Failure, STATE_FORMAT, State};
use wr_connect_update::{Outcome, Version};

fn version(text: &str) -> Version {
    text.parse().unwrap()
}

fn example() -> State {
    let failure = Failure {
        version: version("1.1.0"),
        reason: "It stopped.".into(),
    };
    State {
        format: STATE_FORMAT,
        current: version("1.0.0"),
        previous: Some(version("1.1.0")),
        proven: Some(version("1.0.0")),
        attempts: 1,
        last_failure: Some(failure.clone()),
        rolled_back: Some(failure),
    }
}

/// Later keepers and hosts must be able to read what an installed keeper wrote.
#[test]
fn the_saved_form_never_changes() {
    let failure = json!({"version": "1.1.0", "reason": "It stopped."});
    let mut json = json!({
        "format": 1,
        "current": "1.0.0",
        "previous": "1.1.0",
        "proven": "1.0.0",
        "attempts": 1,
        "last_failure": failure,
        "rolled_back": failure,
    });
    assert_eq!(serde_json::to_value(example()).unwrap(), json);
    json["later"] = 1.into();
    assert_eq!(serde_json::from_value::<State>(json).unwrap(), example());
}

#[test]
fn nothing_is_built_yet() {
    fn refused<T>(result: Outcome<T>) {
        assert!(result.err().unwrap().contains("not built yet"));
    }
    let layout = Layout::new(Path::new("programs"), Path::new("data"));
    let mut state = example();
    let new = version("1.2.0");
    refused(State::load(&layout));
    refused(State::recover(&layout));
    refused(state.save(&layout));
    refused(state.next_start());
    refused(state.healthy(new));
    refused(state.stopped(new));
    refused(state.failed(new, "It stopped."));
    refused(state.check_newer(new));
    refused(state.installed(new));
    refused(state.allow_retry());
    assert_eq!(state, example());
}
