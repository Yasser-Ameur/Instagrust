//! A seeded generator of `FEATURES_V1` rows (DESIGN 4.2.9, 4.7.3) with a planted non linear label.
//!
//! Only IEEE basic operations are used (no `ln`, `exp`, `sin`), so one seed gives the same bytes on
//! any machine. The values are exactly representable as `f32` and `f64` and print as the shortest
//! text that reads back to the same number, so the CLI, the binding and the evaluator all see the
//! same inputs.

/// `FEATURES_V1`, in order.
pub const FEATURES: [&str; 13] = [
    "age_hours",
    "likes",
    "comments",
    "views",
    "completions",
    "author_followers",
    "is_video",
    "is_reel",
    "caption_chars",
    "viewer_follows_author",
    "viewer_author_likes_30d",
    "viewer_author_comments_30d",
    "position",
];

/// splitmix64.
pub struct Rng(u64);

impl Rng {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1) with 53 bits.
    #[allow(clippy::cast_precision_loss, reason = "53 bits fit a f64 exactly")]
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// One candidate, in `FEATURES_V1` order. The ranges follow the definitions of DESIGN 4.7.3:
/// a candidate is at most 72 hours old, counts are whole numbers, `is_reel` implies `is_video`,
/// the caption holds at most 2,200 characters (`posts.caption` CHECK), `position` is below the
/// timeline capacity of 300. DESIGN gives no feature a missing value.
pub fn row(rng: &mut Rng) -> [f64; 13] {
    let u = rng.unit();
    // Newer posts are more common: age in 1/64 hour steps over [0, 72).
    let age = (u * u * 72.0 * 64.0).floor() / 64.0;
    let v = rng.unit();
    let views = (v * v * v * 50_000.0).floor();
    let completions = (views * (0.2 + 0.6 * rng.unit())).floor();
    let likes = (views * 0.15 * rng.unit()).floor();
    let comments = (likes * 0.2 * rng.unit()).floor();
    let f = rng.unit();
    let followers = (f * f * f * f * 2_000_000.0).floor();
    let kind = rng.unit();
    let (is_video, is_reel) = if kind < 0.55 {
        (0.0, 0.0)
    } else if kind < 0.70 {
        (1.0, 0.0)
    } else {
        (1.0, 1.0)
    };
    let c = rng.unit();
    let caption = if rng.unit() < 0.15 {
        0.0
    } else {
        (c * c * 2200.0).floor()
    };
    let follows = if rng.unit() < 0.6 { 1.0 } else { 0.0 };
    let a = rng.unit();
    let likes30 = if follows > 0.5 {
        (a * a * a * 12.0).floor()
    } else {
        (a * a * a * a * 3.0).floor()
    };
    let comments30 = (likes30 * rng.unit() * 0.5).floor();
    let position = (rng.unit() * 300.0).floor();
    [
        age,
        likes,
        comments,
        views,
        completions,
        followers,
        is_video,
        is_reel,
        caption,
        follows,
        likes30,
        comments30,
        position,
    ]
}

/// The planted label: a score with interactions, thresholds and a periodic term, plus a bell
/// shaped noise, positive when above zero. Not a model of anything real.
pub fn label(rng: &mut Rng, r: &[f64; 13]) -> u8 {
    let [
        age,
        likes,
        _comments,
        views,
        completions,
        followers,
        is_video,
        is_reel,
        caption,
        follows,
        likes30,
        _c30,
        position,
    ] = *r;
    let rate = completions / views.max(1.0);
    let mut z = -1.2;
    // Completion rate matters for videos only.
    z += 3.0 * (rate - 0.4) * is_video;
    // Fresh and already liked.
    if age < 6.0 && likes > 20.0 {
        z += 1.4;
    }
    // Affinity, saturating.
    z += 1.1 * follows + 0.35 * likes30.min(6.0);
    // A reel with a long caption loses, a reel with a short one wins.
    if is_reel > 0.5 {
        z += if caption > 300.0 { -1.0 } else { 0.9 };
    }
    // Exclusive or of video and follow.
    if (is_video > 0.5) != (follows > 0.5) {
        z += 0.6;
    }
    // Position, saturating.
    z -= 0.012 * position.min(120.0);
    // A triangle wave of the age.
    let phase = (age % 14.0 - 7.0).abs() / 7.0;
    z += 0.9 * (phase - 0.5);
    // A big author with few views.
    if followers > 100_000.0 && views < 500.0 {
        z -= 1.2;
    }
    let noise = (rng.unit() + rng.unit() + rng.unit() - 1.5) * 1.6;
    u8::from(z + noise > 0.0)
}

/// Writes `rows` rows as a tab separated file with a header line. With `with_label` the first
/// column is `label` (the training layout). With `missing` some features of a row are written as
/// `NaN`, a stress case that DESIGN does not define for `FEATURES_V1`: the label is planted from
/// the values before they are masked.
#[must_use]
pub fn dataset(seed: u64, rows: usize, with_label: bool, missing: bool) -> String {
    let mut rng = Rng::new(seed);
    let mut out = String::new();
    if with_label {
        out.push_str("label\t");
    }
    out.push_str(&FEATURES.join("\t"));
    out.push('\n');
    for _ in 0..rows {
        let r = row(&mut rng);
        let y = label(&mut rng, &r);
        if with_label {
            out.push_str(&format!("{y}\t"));
        }
        for (i, x) in r.iter().enumerate() {
            if i > 0 {
                out.push('\t');
            }
            // Columns 5 (author_followers), 8 (caption_chars), 10 and 11 (affinity) can be
            // missing in the stress case. The draw is made for every row so rows stay aligned.
            let masked = missing && matches!(i, 5 | 8 | 10 | 11) && rng.unit() < 0.08;
            if masked {
                out.push_str("NaN");
            } else {
                out.push_str(&format!("{x}"));
            }
        }
        out.push('\n');
    }
    out
}
