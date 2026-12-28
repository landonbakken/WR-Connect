//! Joins the window to the code that updates an installed client on Windows.

use std::sync::Arc;

use wr_connect_keeper::update::{Download, Fetch};
use wr_connect_setup::update::{self, Installed, LIMITS, Step, Web, look, verified};
use wr_connect_update::Version;

use super::{Found, Progress, Updates};

pub fn installed() -> Option<Arc<dyn Updates>> {
    Some(Arc::new(Installed::find()?))
}

pub fn newest() -> Option<Version> {
    let (mut manifest, mut signature) = (Vec::new(), Vec::new());
    Web.fetch(&Download::Manifest, &mut manifest).ok()?;
    Web.fetch(&Download::Signature, &mut signature).ok()?;
    let release = verified(&manifest, &signature).ok()?;
    Some(release.version)
}

impl Updates for Installed {
    fn on_trial(&self) -> bool {
        self.on_trial()
    }

    fn prove(&self) {
        let web: Arc<dyn Fetch> = Arc::new(Web);
        self.prove(&web, verified, &LIMITS);
    }

    fn look(&self, show: &dyn Fn(Progress)) -> Found {
        let web: Arc<dyn Fetch> = Arc::new(Web);
        let show = |step| {
            show(match step {
                Step::Checking => None,
                Step::Downloading { version, percent } => Some((version, percent)),
            });
        };
        match look(self, &web, verified, &LIMITS, &show) {
            Ok(update::Found::Nothing) => Found::Nothing,
            Ok(update::Found::NoAnswer(why)) => Found::NoAnswer(why),
            Ok(update::Found::Ready(ready)) => {
                Found::Ready(Box::new(move |words| ready.start(words)))
            }
            Err(why) => Found::Failed(why),
        }
    }
}
