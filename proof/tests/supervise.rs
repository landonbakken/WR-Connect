use std::time::Duration;
use wr_connect_proof::cli::Previous;
use wr_connect_proof::supervise::{
    AgentCheck, EXIT_HUNG, FIRST_BACKOFF, NO_SESSION, check_agent, may_start, next_backoff,
};

#[test]
fn the_exit_code_says_how_the_agent_ended() {
    let ended = |code| check_agent(Some(code), 1, 1);
    assert_eq!(ended(0), AgentCheck::Ended(Previous::Stopped));
    assert_eq!(ended(EXIT_HUNG), AgentCheck::Ended(Previous::Hung));
    for code in [1, 101, 0xC000_0005] {
        assert_eq!(ended(code), AgentCheck::Ended(Previous::Crashed));
    }
}

#[test]
fn the_agent_follows_the_monitor() {
    assert_eq!(check_agent(None, 1, 1), AgentCheck::Keep);
    assert_eq!(check_agent(None, 1, 2), AgentCheck::Moved);
    assert_eq!(check_agent(None, 1, NO_SESSION), AgentCheck::Moved);
    assert_eq!(
        check_agent(Some(1), 1, 2),
        AgentCheck::Ended(Previous::Crashed),
        "a crash still counts if the monitor moved too"
    );
}

#[test]
fn restarts_slow_down_and_recover() {
    let mut wait = FIRST_BACKOFF;
    let mut waits = Vec::new();
    for _ in 0..6 {
        wait = next_backoff(wait, Duration::from_secs(5));
        waits.push(wait.as_secs());
    }
    assert_eq!(waits, [2, 4, 8, 16, 30, 30]);
    assert_eq!(next_backoff(wait, Duration::from_secs(60)).as_secs(), 30);
    assert_eq!(next_backoff(wait, Duration::from_secs(61)), FIRST_BACKOFF);
}

#[test]
fn an_agent_starts_only_when_it_can() {
    assert!(may_start(false, 1, true));
    assert!(!may_start(true, 1, true), "one is running");
    assert!(!may_start(false, NO_SESSION, true), "nothing to show");
    assert!(!may_start(false, 1, false), "still waiting");
}
