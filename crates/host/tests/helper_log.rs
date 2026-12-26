//! What the user helper can put in the log.

use std::time::Instant;

use wr_connect_host::link::messages::{HelperToMain, NetworkToMain};
use wr_connect_host::roles::main_loop::*;

fn lines(main: &mut MainLoop, event: Event, now: Instant) -> usize {
    let actions = main.handle(event, now).into_iter();
    actions.filter(|a| matches!(a, Action::Log(_))).count()
}

#[test]
fn it_cannot_use_up_the_room_of_the_others() {
    let mut now = Instant::now();
    let mut main = MainLoop::new(now);
    // The network process is 1 and the helper is 3.
    main.handle(Event::Address(Some(([100, 64, 0, 1], 1000).into())), now);
    main.handle(Event::Console(Some(7)), now);
    main.handle(Event::User(Some(7)), now);
    let problem = |text: String| Event::Helper {
        run: 3,
        message: HelperToMain::Problem(text),
    };
    let flood: usize = (0..1000)
        .map(|i| lines(&mut main, problem(format!("number {i}")), now))
        .sum();
    assert_eq!(flood, MOST_HELPER_SAID);
    let wrong = Event::Network {
        run: 1,
        message: NetworkToMain::Problem("a wrong key".into()),
    };
    assert_eq!(lines(&mut main, wrong, now), 1);
    // Later it has room again.
    now += SAY_AGAIN_AFTER;
    assert_eq!(lines(&mut main, problem("number 1".into()), now), 1);
}
