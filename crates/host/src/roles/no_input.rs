//! The agent without a keyboard and mouse, for `console`. See [`super::start::Mode::Console`].

use wr_connect_protocol::messages::{Button, Key};
use wr_connect_update::Outcome;

use super::agent::{input::Place, screen::RealScreen, serve};
use super::start::AgentWords;
use crate::input::{Event, Injector};
use crate::link::pipes;

/// The same as [`super::agent::run`], except that all input is thrown away.
pub fn run(words: &[String]) -> Outcome<()> {
    let words = AgentWords::parse(words)?;
    if pipes::parent()? != words.main {
        return Err("The agent was not started by the host.".into());
    }
    let (to_main, from_main) = pipes::connect(&words.pipe, words.main)?;
    serve(from_main, to_main, RealScreen::new, || (Nowhere, Nowhere))
}

struct Nowhere;

impl Injector for Nowhere {
    fn inject(&mut self, _: Event) -> Outcome<()> {
        Ok(())
    }
}

impl Place for Nowhere {
    fn follow(&mut self) -> Outcome<()> {
        Ok(())
    }

    fn reattach(&mut self) -> Outcome<()> {
        Ok(())
    }

    /// Nothing, even if a key is down: it is the person at this PC who holds it.
    fn pressed(&self) -> (Vec<Key>, Vec<Button>) {
        (Vec::new(), Vec::new())
    }
}
