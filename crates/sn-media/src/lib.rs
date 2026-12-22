//! Media: resumable uploads, quotas, the media assets and their blobs with the reference counts
//! and garbage collection around them, the image and video jobs, the sandbox that confines decoders, the
//! image worker and its protocol, and the video helpers around ffprobe and ffmpeg (DESIGN 4.2.6,
//! 4.6, 4.9).

mod blobs;
mod disk;
mod hls;
mod jobs;
mod media;
#[cfg(test)]
mod plans;
#[cfg(feature = "test-seams")]
mod seams;
mod upload;
mod video_job;

#[cfg(test)]
pub(crate) mod scratch {
    use std::path::{Path, PathBuf};

    /// A folder under the system's temporary folder for one unit test, created empty and removed
    /// on drop, so a test that fails leaves nothing behind either.
    pub(crate) struct TempDir(PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> TempDir {
            let dir = std::env::temp_dir().join(format!("sn-media-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::create_dir_all(&dir);
            TempDir(dir)
        }
    }

    impl std::ops::Deref for TempDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for TempDir {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<std::ffi::OsStr> for TempDir {
        fn as_ref(&self) -> &std::ffi::OsStr {
            self.0.as_os_str()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

pub mod sandbox;
pub mod video;
pub mod worker;

pub use media::{ImageSource, Media};
#[cfg(feature = "test-seams")]
pub use seams::AfterCommit;
pub use sn_core::MediaView;
pub use upload::router;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadPurpose {
    PostImage,
    PostVideo,
    ReelVideo,
    StoryVideo,
    Avatar,
    ChatAttachment,
    HistoryArchive,
    Backup,
    /// The photo of an Instant: processed like a post image, never given an address (its renditions
    /// are stored under `Ext::Private`, which the media host does not serve).
    InstantImage,
} // stored 1..9 in that order

impl UploadPurpose {
    /// The stored value, 1 to 9 in the order of the enum.
    pub(crate) fn as_i16(self) -> i16 {
        match self {
            UploadPurpose::PostImage => 1,
            UploadPurpose::PostVideo => 2,
            UploadPurpose::ReelVideo => 3,
            UploadPurpose::StoryVideo => 4,
            UploadPurpose::Avatar => 5,
            UploadPurpose::ChatAttachment => 6,
            UploadPurpose::HistoryArchive => 7,
            UploadPurpose::Backup => 8,
            UploadPurpose::InstantImage => 9,
        }
    }

    pub(crate) fn from_i16(v: i16) -> Option<UploadPurpose> {
        Some(match v {
            1 => UploadPurpose::PostImage,
            2 => UploadPurpose::PostVideo,
            3 => UploadPurpose::ReelVideo,
            4 => UploadPurpose::StoryVideo,
            5 => UploadPurpose::Avatar,
            6 => UploadPurpose::ChatAttachment,
            7 => UploadPurpose::HistoryArchive,
            8 => UploadPurpose::Backup,
            9 => UploadPurpose::InstantImage,
            _ => return None,
        })
    }

    /// Purposes whose upload becomes a media asset; the others are client side ciphertext that
    /// becomes one blob (DESIGN 4.9.1).
    pub(crate) fn is_media(self) -> bool {
        !self.is_ciphertext()
    }

    pub(crate) fn is_ciphertext(self) -> bool {
        matches!(
            self,
            UploadPurpose::ChatAttachment | UploadPurpose::HistoryArchive | UploadPurpose::Backup
        )
    }

    pub(crate) fn is_video(self) -> bool {
        matches!(
            self,
            UploadPurpose::PostVideo | UploadPurpose::ReelVideo | UploadPurpose::StoryVideo
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaState {
    Uploaded,
    Processing,
    Ready,
    Failed,
    Deleted,
}

impl MediaState {
    /// The stored value: 0 uploaded, 1 processing, 2 ready, 3 failed, 4 deleted.
    pub(crate) fn from_i16(v: i16) -> Option<MediaState> {
        Some(match v {
            0 => MediaState::Uploaded,
            1 => MediaState::Processing,
            2 => MediaState::Ready,
            3 => MediaState::Failed,
            4 => MediaState::Deleted,
            _ => return None,
        })
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            MediaState::Uploaded => "uploaded",
            MediaState::Processing => "processing",
            MediaState::Ready => "ready",
            MediaState::Failed => "failed",
            MediaState::Deleted => "deleted",
        }
    }
}

#[derive(Clone, Debug)]
pub struct MediaSummary {
    pub media_id: sn_core::Id,
    pub owner_id: sn_core::Id,
    pub purpose: UploadPurpose,
    pub state: MediaState,
    pub duration_ms: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}
