//! Test seams, compiled only with the `test-seams` feature, which only this crate's own tests
//! enable (through its dev-dependency on itself). A build without the feature has no way to set
//! the clock or to pause a completion.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use futures_util::future::BoxFuture;
use sn_core::{Id, Timestamp};

use crate::Media;

/// What a test runs between a completion's commit and its answer, given the upload's id.
pub type AfterCommit = Arc<dyn Fn(Id) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Default)]
pub(crate) struct Seams {
    /// The set time and the moment it was set: the time then runs on with the real clock.
    clock: Mutex<Option<(Timestamp, Instant)>>,
    after_commit: Mutex<Option<AfterCommit>>,
    /// The wall time the video job gives FFmpeg in place of the 15 minutes of DESIGN 4.9.4.
    video_timeout: Mutex<Option<std::time::Duration>>,
}

impl Seams {
    /// The set time plus the real time passed since, if a test set one.
    pub(crate) fn now(&self) -> Option<Timestamp> {
        let set = *self.clock.lock().unwrap_or_else(PoisonError::into_inner);
        set.map(|(at, since)| at + since.elapsed())
    }

    /// Runs the test's hook, if any, after a completion committed and before it answers.
    pub(crate) async fn after_commit(&self, upload: Id) {
        let hook = self
            .after_commit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook(upload).await;
        }
    }

    /// The video wall time a test set, if any.
    pub(crate) fn video_timeout(&self) -> Option<std::time::Duration> {
        *self
            .video_timeout
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Media {
    /// Sets the time the upload paths and `upload.gc` read, which then runs on from `at` with the
    /// real clock (`None` returns to the system clock).
    pub fn set_clock(&self, at: Option<Timestamp>) {
        *self
            .inner
            .seams
            .clock
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = at.map(|at| (at, Instant::now()));
    }

    /// Sets the wall time the video job gives FFmpeg (`None` returns to 15 minutes), so a test
    /// can make a transcode time out.
    pub fn set_video_timeout(&self, wall: Option<std::time::Duration>) {
        *self
            .inner
            .seams
            .video_timeout
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = wall;
    }

    /// Sets the hook a completion runs between its commit and its answer.
    pub fn set_after_commit(&self, hook: Option<AfterCommit>) {
        *self
            .inner
            .seams
            .after_commit
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = hook;
    }
}
