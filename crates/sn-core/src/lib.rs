//! Types every other crate shares: ids, configuration, enums, the API error and JSON extractor,
//! response shapes and the in-process event bus.

pub mod config;
pub mod dto;
pub mod enums;
pub mod error;
pub mod events;
pub mod id;
pub mod json;
pub mod limits;
pub mod metrics;
pub mod page;

pub use config::*;
pub use dto::{ImageRef, MediaView, SizedUrl};
pub use enums::{EngagementKind, FeedMode, PostKind, Role, Surface};
pub use error::{ApiError, ErrorCode};
pub use events::{Bus, SocialEvent};
pub use id::{EPOCH_UNIX_MS, Id, IdError, IdGen, IdParseError};
pub use json::Json;
pub use limits::{
    MAX_KEYS_PER_RULE, MAX_KEYS_PER_SHARD, RateKey, RateLimiter, RateRefusal, client_ip,
    client_ip_trusted,
};
pub use metrics::{Counter, Gauge, Histogram, Metrics};
pub use page::{Page, clamp_limit};

/// The product name, read from `product.toml` by the build script.
pub const PRODUCT_NAME: &str = env!("SN_PRODUCT_NAME");

/// A boxed future, for trait methods that return one.
pub type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// A point in time with its UTC offset.
pub type Timestamp = time::OffsetDateTime;
