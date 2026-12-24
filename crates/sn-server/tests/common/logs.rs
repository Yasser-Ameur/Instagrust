#![allow(
    clippy::unwrap_used,
    reason = "test helpers fail the test by panicking"
)]

//! Everything this test binary logs, for the test that searches it.

use std::io::Write;
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::util::SubscriberInitExt as _;

#[derive(Clone, Default)]
pub struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Installs the capture as the global subscriber, at TRACE and with the records of the `log`
/// crate, as the server's own logger takes them. A subscriber set for one thread is not enough:
/// it misses blocking threads, and a test that looks for what must not be logged then passes on
/// what it did not see. A second test in the same binary panics here: the two would have to
/// share one capture and take turns.
pub fn capture() -> Logs {
    let logs = Logs::default();
    let writer = logs.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(FmtSpan::FULL)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish()
        .init();
    std::thread::spawn(|| tracing::info!("canary from another thread"))
        .join()
        .unwrap();
    assert!(
        logs.text().contains("canary from another thread"),
        "the capture misses other threads"
    );
    logs
}
