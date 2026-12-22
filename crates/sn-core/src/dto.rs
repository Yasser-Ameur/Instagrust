//! Response shapes shared by several crates (JSON shapes in DESIGN 4.4.2).

use serde::{Deserialize, Serialize};

use crate::Id;

/// One rendition of an image or poster.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SizedUrl {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

/// A ready image with its placeholder and renditions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ImageRef {
    pub thumbhash: String,
    pub width: u32,
    pub height: u32,
    pub renditions: Vec<SizedUrl>,
}

/// A media asset as the client sees it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MediaView {
    pub id: Id,
    /// `image` or `video`.
    pub kind: String,
    /// `uploaded`, `processing`, `ready` or `failed`.
    pub state: String,
    /// The failure code string when `state` is `failed`.
    pub failure: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_ms: Option<u32>,
    pub thumbhash: Option<String>,
    pub renditions: Vec<SizedUrl>,
    pub poster: Option<SizedUrl>,
    pub hls: Option<String>,
}
