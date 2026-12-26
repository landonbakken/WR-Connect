//! The thread that does the network's work.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use tokio::runtime::{Builder, Runtime};
use tokio::sync::Notify;

pub fn runtime() -> io::Result<Runtime> {
    Builder::new_current_thread().enable_all().build()
}

/// Dropping it asks the work to stop and waits for that.
pub struct Worker {
    stop: Arc<Notify>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// `work` must end soon after its `Notify` is notified.
    pub fn start<F>(runtime: Runtime, work: impl FnOnce(Arc<Notify>) -> F) -> io::Result<Self>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let stop = Arc::new(Notify::new());
        let work = work(stop.clone());
        let thread = thread::Builder::new()
            .name("network".into())
            .spawn(move || runtime.block_on(work))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Windows timers are otherwise up to 16 ms late, and QUIC spreads its packets out with them. It
/// costs power, so hold it only during a session. The checks send too little to need it.
pub struct PreciseTimers;

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(milliseconds: u32) -> u32;
    fn timeEndPeriod(milliseconds: u32) -> u32;
}

impl PreciseTimers {
    pub fn start() -> Self {
        #[cfg(windows)]
        // SAFETY: it only takes a number.
        unsafe {
            timeBeginPeriod(1);
        }
        Self
    }
}

impl Drop for PreciseTimers {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: it only takes a number, the same one as in `start`.
        unsafe {
            timeEndPeriod(1);
        }
    }
}
