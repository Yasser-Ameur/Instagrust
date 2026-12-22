//! The stage 1 score, the features logged with a ranked impression, and the cursor of ranked and
//! popular pages (DESIGN 4.7.3).

use sn_core::PostKind;
use sn_social::Counts;

/// The model versions logged with each mode's impressions.
pub const RANKED_MODEL: &str = "ranked-0";
pub const POPULAR_MODEL: &str = "popular-1";
pub const CHRONO_MODEL: &str = "chrono-1";

pub use crate::score::age_hours;

/// The `ranked-0` score of a post's counts (`score::score_parts`).
pub fn score(c: &Counts, age_hours: f64) -> f64 {
    crate::score::score_parts(c.likes, c.comments, c.completions, age_hours)
}

/// What the features of one served post are computed from.
pub struct FeatureInput {
    pub age_hours: f64,
    pub counts: Counts,
    pub author_followers: u64,
    pub kind: PostKind,
    pub caption_chars: i32,
    pub viewer_follows_author: bool,
    pub affinity_likes: u32,
    pub affinity_comments: u32,
    pub position: i16,
}

/// The `FEATURES_V1` vector, in that order: age_hours, likes, comments, views, completions,
/// author_followers, is_video, is_reel, caption_chars, viewer_follows_author, the two 30 day
/// affinity counts and position.
pub fn features(f: &FeatureInput) -> Vec<f32> {
    let flag = |b: bool| if b { 1.0 } else { 0.0 };
    vec![
        f.age_hours as f32,
        f.counts.likes as f32,
        f.counts.comments as f32,
        f.counts.views as f32,
        f.counts.completions as f32,
        f.author_followers as f32,
        flag(matches!(f.kind, PostKind::Video | PostKind::Reel)),
        flag(f.kind == PostKind::Reel),
        f.caption_chars as f32,
        flag(f.viewer_follows_author),
        f.affinity_likes as f32,
        f.affinity_comments as f32,
        f32::from(f.position),
    ]
}

/// A request id as 32 lower case hex digits.
pub fn hex(id: &[u8; 16]) -> String {
    format!("{:032x}", u128::from_be_bytes(*id))
}

/// The cursor of a ranked or popular page: `<request_id hex>.<offset>`.
pub fn format_cursor(request_id: &[u8; 16], offset: usize) -> String {
    format!("{}.{offset}", hex(request_id))
}

/// Reads a cursor of `format_cursor`: exactly 32 hex digits, a dot and a decimal offset with
/// no sign. Anything else is None.
pub fn parse_cursor(text: &str) -> Option<([u8; 16], usize)> {
    let (id, offset) = text.split_once('.')?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if offset.is_empty() || !offset.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = u128::from_str_radix(id, 16).ok()?.to_be_bytes();
    Some((id, offset.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(likes: i64, comments: i64, completions: i64) -> Counts {
        Counts {
            likes,
            comments,
            views: 0,
            completions,
        }
    }

    #[test]
    fn score_formula() {
        // (0 + 0 + 0 + 1) / 2^1.5
        let fresh = score(&counts(0, 0, 0), 0.0);
        assert!((fresh - 1.0 / 2f64.powf(1.5)).abs() < 1e-12);
        // (10 + 2 * 3 + 5 * 2 + 1) / (7 + 2)^1.5 = 27 / 27 = 1
        let s = score(&counts(10, 3, 2), 7.0);
        assert!((s - 1.0).abs() < 1e-12, "{s}");
        assert!(score(&counts(5, 0, 0), 1.0) > score(&counts(5, 0, 0), 10.0));
        assert!(
            score(&counts(0, 0, 1), 3.0) > score(&counts(4, 0, 0), 3.0),
            "a completion weighs 5 likes"
        );
        assert_eq!(score(&counts(-3, 0, 0), -1.0), fresh, "no negative inputs");
    }

    #[test]
    fn features_follow_features_v1() {
        let v = features(&FeatureInput {
            age_hours: 1.5,
            counts: Counts {
                likes: 1,
                comments: 2,
                views: 3,
                completions: 4,
            },
            author_followers: 5,
            kind: PostKind::Reel,
            caption_chars: 6,
            viewer_follows_author: true,
            affinity_likes: 7,
            affinity_comments: 8,
            position: 9,
        });
        assert_eq!(v.len(), sn_events::FEATURES_V1.len());
        assert_eq!(
            v,
            vec![
                1.5, 1.0, 2.0, 3.0, 4.0, 5.0, 1.0, 1.0, 6.0, 1.0, 7.0, 8.0, 9.0
            ]
        );
    }

    #[test]
    fn snapshot_cursor() {
        let id = [0xab; 16];
        let c = format_cursor(&id, 40);
        assert_eq!(c, format!("{}.40", "ab".repeat(16)));
        assert_eq!(parse_cursor(&c), Some((id, 40)));
        assert_eq!(parse_cursor(&c.to_uppercase()), Some((id, 40)));
        for bad in [
            "",
            "40",
            "ab.40",
            &format!("{}.", "ab".repeat(16)),
            &format!("{}.+4", "ab".repeat(16)),
            &format!("{}.-4", "ab".repeat(16)),
            &format!("{}.4", "ab".repeat(17)),
            &format!("+{}.4", "a".repeat(31)),
        ] {
            assert_eq!(parse_cursor(bad), None, "{bad:?}");
        }
    }
}
