//! One page of a list response.

use serde::Serialize;

/// Items and the opaque cursor of the next page, if any.
#[derive(Serialize)]
pub struct Page<T: Serialize> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

/// The page size to use: `default` when none was asked for, never below 1 or above `max`.
pub fn clamp_limit(requested: Option<u32>, default: u32, max: u32) -> u32 {
    requested.unwrap_or(default).clamp(1, max.max(1))
}

#[cfg(test)]
mod tests {
    use super::clamp_limit;

    #[test]
    fn limit_is_clamped() {
        assert_eq!(clamp_limit(None, 20, 50), 20);
        assert_eq!(clamp_limit(Some(10), 20, 50), 10);
        assert_eq!(clamp_limit(Some(500), 20, 50), 50);
        assert_eq!(clamp_limit(Some(0), 20, 50), 1);
    }
}
