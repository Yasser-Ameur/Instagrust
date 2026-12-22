//! The synthetic dataset of PERFORMANCE section 2, as rows of COPY text.
//!
//! `generate` is a pure function of its arguments and the seed: it calls `Sink::row` for each
//! row in a fixed order and touches no clock, no database and no random source of the machine,
//! so the same seed gives the same bytes anywhere. The database writer (`seedrun`) and the
//! tests plug in different sinks.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::Seed;
use crate::rng::Rng;
use crate::util::{bytea, iso, mint, parse_date, token};
use crate::zipf::Zipf;

/// The tables the seed writes, in the order that satisfies their foreign keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Table {
    Users,
    Follows,
    Blobs,
    MediaAssets,
    MediaFiles,
    Posts,
    PostMedia,
    PostCounters,
    UserCounters,
    Sessions,
    PasswordCredentials,
}

impl Table {
    pub const ALL: [Table; 11] = [
        Table::Users,
        Table::Follows,
        Table::Blobs,
        Table::MediaAssets,
        Table::MediaFiles,
        Table::Posts,
        Table::PostMedia,
        Table::PostCounters,
        Table::UserCounters,
        Table::Sessions,
        Table::PasswordCredentials,
    ];
}

impl Table {
    pub fn name(self) -> &'static str {
        match self {
            Table::Users => "users",
            Table::Follows => "follows",
            Table::Blobs => "blobs",
            Table::MediaAssets => "media_assets",
            Table::MediaFiles => "media_files",
            Table::Posts => "posts",
            Table::PostMedia => "post_media",
            Table::PostCounters => "post_counters",
            Table::UserCounters => "user_counters",
            Table::Sessions => "sessions",
            Table::PasswordCredentials => "password_credentials",
        }
    }

    /// The columns a row of this table carries, in order. Columns left out take their default:
    /// the timestamps of a session, which must be the time of the seed, not a fixed one.
    pub fn columns(self) -> &'static str {
        match self {
            Table::Users => {
                "id, username, display_name, is_private, show_activity, adult_from, feed_mode_default, reels_mode_default, terms_version, created_at"
            }
            Table::Follows => "follower_id, followee_id, created_at",
            Table::Blobs => "key, ext, byte_size, refcount, zero_since",
            Table::MediaAssets => {
                "id, owner_id, purpose, state, attached_at, width, height, duration_ms, thumbhash, content_hash, byte_size, created_at, updated_at"
            }
            Table::MediaFiles => {
                "media_id, name, blob_key, blob_ext, width, height, bitrate_kbps, byte_size"
            }
            Table::Posts => {
                "id, feed_id, author_id, kind, state, caption, published_at, created_at"
            }
            Table::PostMedia => "post_id, position, media_id",
            Table::PostCounters => {
                "post_id, like_count, comment_count, view_count, completion_count"
            }
            Table::UserCounters => "user_id, post_count, follower_count, following_count",
            Table::Sessions => "id, user_id, token_hash, expires_at, user_agent",
            Table::PasswordCredentials => "user_id, phc",
        }
    }
}

pub trait Sink {
    fn row(&mut self, table: Table, row: &str) -> Result<(), String>;
}

/// Where the dataset sits in time and id space, from the arguments alone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub seed: u64,
    pub users: u64,
    pub photos: u64,
    pub reels: u64,
    pub days: u64,
    pub end_date: String,
    pub start_ms: i64,
    pub step_ms: i64,
    pub zipf: f64,
    pub mean_follows: u64,
    pub max_followers: u64,
    pub cohort_follows: u64,
    pub cohort_start: u64,
    pub login_users: u64,
    pub publishers: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenRow {
    pub index: u64,
    pub user_id: i64,
    pub token: String,
    pub following: u32,
    pub followers: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Publisher {
    pub user_id: i64,
    pub token: String,
    pub followers: u32,
    pub media_ids: Vec<i64>,
}

pub struct Dataset {
    pub manifest: Manifest,
    pub tokens: Vec<TokenRow>,
    pub publishers: Vec<Publisher>,
    pub followees: Followees,
}

/// Followees per user as the generator drew them. `--mean-follows` is the mean outside the
/// cohort, so the overall mean is higher; whoever quotes the dataset quotes both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Followees {
    pub overall_mean: f64,
    pub non_cohort_mean: f64,
    pub cohort_users: u64,
}

impl Followees {
    fn of(following: &[u32], cohort_start: u64) -> Self {
        let start = usize::try_from(cohort_start)
            .unwrap_or(usize::MAX)
            .min(following.len());
        let mean = |part: &[u32]| {
            if part.is_empty() {
                0.0
            } else {
                part.iter().map(|n| f64::from(*n)).sum::<f64>() / part.len() as f64
            }
        };
        Self {
            overall_mean: mean(following),
            non_cohort_mean: mean(following.get(..start).unwrap_or_default()),
            cohort_users: (following.len() - start) as u64,
        }
    }
}

/// The node of the ids the seed mints; `deploy/bench.toml` gives the server 1000, so a post made
/// during a run never repeats a seeded id.
const NODE: i64 = 1001;
/// Offsets, in milliseconds after the id epoch, that keep the id families apart. Users take
/// the first million; ids carry no time in these tables, only order and uniqueness.
const SESSION_BASE: i64 = 1_500_000_000;
const MEDIA_BASE: i64 = 3_000_000_000;
const PUBLISHER_MEDIA_BASE: i64 = 3_100_000_000;
const IMAGE_POOL: u64 = 16;
const VIDEO_POOL: u64 = 4;
/// Posts one publisher may make in an hour under `deploy/bench.toml` (`post`, burst 10).
pub const PUBLISHER_MEDIA: u64 = 10;
/// Every login user signs in with this password; the hash in `password_credentials` is its.
pub const LOGIN_PASSWORD: &str = "sn-bench-password";
const L_PERM: u64 = 1;
const L_FOLLOWS: u64 = 2;
const L_POSTS: u64 = 3;
const DAY_MS: i64 = 86_400_000;

pub fn id_at(offset_ms: i64) -> i64 {
    (offset_ms << 22) | (NODE << 12)
}

pub fn user_id(index: u64) -> i64 {
    id_at(i64::try_from(index).unwrap_or(0))
}

pub fn username(index: u64) -> String {
    format!("u{index:08}")
}

pub fn session_id(index: u64) -> i64 {
    id_at(SESSION_BASE + i64::try_from(index).unwrap_or(0))
}

impl Manifest {
    pub fn total_posts(&self) -> u64 {
        self.photos + self.reels
    }

    /// The id of post `j`, counting from the oldest. Post ids carry their publication time,
    /// because the feed ages posts by it.
    pub fn post_id(&self, j: u64) -> Result<i64, String> {
        mint(
            self.start_ms + i64::try_from(j).unwrap_or(0) * self.step_ms,
            NODE,
        )
    }

    fn is_reel(&self, j: u64) -> bool {
        let (j, total, reels) = (
            u128::from(j),
            u128::from(self.total_posts()),
            u128::from(self.reels),
        );
        total > 0 && (j + 1) * reels / total > j * reels / total
    }

    /// The `q`th unattached image of a publisher, for the posts it makes during a run.
    pub fn publisher_media(&self, rank: u64, q: u64) -> i64 {
        id_at(PUBLISHER_MEDIA_BASE + i64::try_from(rank * PUBLISHER_MEDIA + q).unwrap_or(0))
    }
}

pub fn layout(args: &Seed, seed: u64) -> Result<Manifest, String> {
    let end = parse_date(&args.end_date)?;
    let total = args.posts + args.reels;
    let span = i64::try_from(args.days).map_err(|_| "--days is too large".to_owned())? * DAY_MS;
    let total_i = i64::try_from(total).map_err(|_| "--posts is too large".to_owned())?;
    if total_i > span {
        return Err(format!(
            "{total} posts do not fit in {} days at one a millisecond",
            args.days
        ));
    }
    let step_ms = if total_i == 0 { 1 } else { span / total_i };
    let start_ms = end - span;
    mint(start_ms, NODE)?;
    let cohort = args
        .cohort_users
        .unwrap_or((args.users / 20).clamp(1, 5_000))
        .min(args.users);
    Ok(Manifest {
        seed,
        users: args.users,
        photos: args.posts,
        reels: args.reels,
        days: args.days,
        end_date: args.end_date.clone(),
        start_ms,
        step_ms,
        zipf: args.zipf,
        mean_follows: args.mean_follows,
        max_followers: args.max_followers,
        cohort_follows: args.cohort_follows,
        cohort_start: args.users - cohort,
        login_users: args.login_users.min(args.users),
        publishers: args.publishers.min(args.users),
    })
}

fn put(sink: &mut dyn Sink, table: Table, fields: &[&str]) -> Result<(), String> {
    sink.row(table, &fields.join("\t"))
}

/// Who `follower` follows: `want` distinct users, drawn by popularity, skipping the follower
/// and any user already at the follower cap. The first draws are Zipf; if popular users are
/// all taken, a scan from a random place fills the rest, so the count asked for is the count
/// given whenever the cap leaves room.
#[allow(
    clippy::too_many_arguments,
    reason = "one caller, and each argument is a different table of the draw"
)]
fn pick_followees(
    follower: usize,
    want: usize,
    perm: &[u32],
    zipf: &Zipf,
    followers: &[u32],
    cap: u32,
    rng: &mut Rng,
    seen: &mut HashSet<u32>,
) -> Vec<u32> {
    seen.clear();
    let mut chosen = Vec::with_capacity(want);
    let usable = |u: u32, seen: &HashSet<u32>| {
        u as usize != follower
            && !seen.contains(&u)
            && followers.get(u as usize).is_some_and(|n| *n < cap)
    };
    let mut tries = 0;
    while chosen.len() < want && tries < want * 40 + 100 {
        tries += 1;
        let Some(&u) = perm.get(zipf.sample(rng)) else {
            break;
        };
        if usable(u, seen) {
            seen.insert(u);
            chosen.push(u);
        }
    }
    if chosen.len() < want {
        let n = perm.len();
        let start = rng.below(n as u64) as usize;
        for off in 0..n {
            if chosen.len() == want {
                break;
            }
            let u = ((start + off) % n) as u32;
            if usable(u, seen) {
                seen.insert(u);
                chosen.push(u);
            }
        }
    }
    chosen
}

pub fn generate(args: &Seed, seed: u64, phc: &str, sink: &mut dyn Sink) -> Result<Dataset, String> {
    let m = layout(args, seed)?;
    let n = usize::try_from(m.users).map_err(|_| "--users is too large".to_owned())?;
    let root = Rng::new(seed);
    let at = |ms: i64| iso(ms);
    let created = at(m.start_ms - 30 * DAY_MS);
    let first_day = at(m.start_ms);

    // Users.
    for i in 0..m.users {
        let id = user_id(i).to_string();
        let name = username(i);
        let display = format!("User {i}");
        put(
            sink,
            Table::Users,
            &[
                &id,
                &name,
                &display,
                "f",
                "t",
                "1990-01-01",
                "3",
                "3",
                "1",
                &created,
            ],
        )?;
    }

    // Follows. The most popular rank is a random user, not the oldest one.
    let zipf = Zipf::new(n, m.zipf).ok_or("--zipf must be a positive number")?;
    let mut perm: Vec<u32> =
        (0..u32::try_from(n).map_err(|_| "--users is too large".to_owned())?).collect();
    root.fork(L_PERM, 0).shuffle(&mut perm);
    let cap = u32::try_from(m.max_followers).unwrap_or(u32::MAX);
    let mut followers = vec![0u32; n];
    let mut following = vec![0u32; n];
    let mut seen = HashSet::new();
    for f in 0..n {
        let mut rng = root.fork(L_FOLLOWS, f as u64);
        let want = if f as u64 >= m.cohort_start {
            m.cohort_follows
        } else {
            1 + rng.below((2 * m.mean_follows).saturating_sub(1).max(1))
        };
        let want = usize::try_from(want).unwrap_or(usize::MAX).min(n - 1);
        let chosen = pick_followees(f, want, &perm, &zipf, &followers, cap, &mut rng, &mut seen);
        let follower_id = user_id(f as u64).to_string();
        for u in &chosen {
            let followee_id = user_id(u64::from(*u)).to_string();
            put(
                sink,
                Table::Follows,
                &[&follower_id, &followee_id, &first_day],
            )?;
            if let Some(count) = followers.get_mut(*u as usize) {
                *count += 1;
            }
        }
        if let Some(count) = following.get_mut(f) {
            *count = u32::try_from(chosen.len()).unwrap_or(u32::MAX);
        }
    }

    // The publishers: the best followed users, ties by index.
    let mut ranked: Vec<usize> = (0..n).collect();
    ranked.sort_by_key(|i| {
        (
            std::cmp::Reverse(followers.get(*i).copied().unwrap_or(0)),
            *i,
        )
    });
    ranked.truncate(usize::try_from(m.publishers).unwrap_or(0));

    // Media: a small pool every post points at, and the unattached images of the publishers.
    // No file is written; the rows say where the renditions would be.
    let blob = |label: &str| {
        let key = Sha256::digest(format!("sn-bench blob {label}").as_bytes());
        bytea(&key)
    };
    let thumb = bytea(
        Sha256::digest(b"sn-bench thumbhash")
            .get(..25)
            .unwrap_or_default(),
    );
    let image_files = |sink: &mut dyn Sink, media: &str, pool: u64| -> Result<(), String> {
        for (name, w, h) in [
            ("img_1080", 1080, 1350),
            ("img_640", 640, 800),
            ("img_320", 320, 400),
        ] {
            let key = blob(&format!("image {pool} {name}"));
            put(
                sink,
                Table::MediaFiles,
                &[
                    media,
                    name,
                    &key,
                    "1",
                    &w.to_string(),
                    &h.to_string(),
                    "\\N",
                    "150000",
                ],
            )?;
        }
        Ok(())
    };
    let owner = user_id(0).to_string();
    let mut pool_ids = Vec::new();
    for k in 0..IMAGE_POOL + VIDEO_POOL {
        let video = k >= IMAGE_POOL;
        let id = id_at(MEDIA_BASE + i64::try_from(k).unwrap_or(0));
        let ids = id.to_string();
        let (purpose, w, h, dur) = if video {
            ("3", "1080", "1920", "15000")
        } else {
            ("1", "1080", "1350", "\\N")
        };
        let hash = bytea(&Sha256::digest(format!("sn-bench media {k}").as_bytes()));
        put(
            sink,
            Table::MediaAssets,
            &[
                &ids, &owner, purpose, "2", &first_day, w, h, dur, &thumb, &hash, "450000",
                &created, &created,
            ],
        )?;
        if video {
            let poster = blob(&format!("video {k} poster"));
            put(
                sink,
                Table::MediaFiles,
                &[&ids, "poster", &poster, "1", "1080", "1920", "\\N", "90000"],
            )?;
            let master = blob(&format!("video {k} master"));
            put(
                sink,
                Table::MediaFiles,
                &[
                    &ids,
                    "hls/master.m3u8",
                    &master,
                    "2",
                    "\\N",
                    "\\N",
                    "\\N",
                    "400",
                ],
            )?;
        } else {
            image_files(sink, &ids, k)?;
        }
        pool_ids.push(id);
    }
    let mut publishers = Vec::new();
    for (rank, idx) in ranked.iter().enumerate() {
        let user = user_id(*idx as u64).to_string();
        let mut media_ids = Vec::new();
        for q in 0..PUBLISHER_MEDIA {
            let id = m.publisher_media(rank as u64, q);
            let ids = id.to_string();
            let hash = bytea(&Sha256::digest(
                format!("sn-bench publisher media {rank} {q}").as_bytes(),
            ));
            put(
                sink,
                Table::MediaAssets,
                &[
                    &ids, &user, "1", "2", "\\N", "1080", "1350", "\\N", &thumb, &hash, "450000",
                    &created, &created,
                ],
            )?;
            image_files(sink, &ids, 0)?;
            media_ids.push(id);
        }
        publishers.push((*idx, media_ids));
    }
    // Blobs: every key the rows above name, once. Re-derive them in the same order.
    for k in 0..IMAGE_POOL {
        for name in ["img_1080", "img_640", "img_320"] {
            put(
                sink,
                Table::Blobs,
                &[
                    &blob(&format!("image {k} {name}")),
                    "1",
                    "150000",
                    "1000000",
                    "\\N",
                ],
            )?;
        }
    }
    for k in IMAGE_POOL..IMAGE_POOL + VIDEO_POOL {
        put(
            sink,
            Table::Blobs,
            &[
                &blob(&format!("video {k} poster")),
                "1",
                "90000",
                "1000000",
                "\\N",
            ],
        )?;
        put(
            sink,
            Table::Blobs,
            &[
                &blob(&format!("video {k} master")),
                "2",
                "400",
                "1000000",
                "\\N",
            ],
        )?;
    }

    // Posts, oldest first, so ids and times rise together.
    let mut posts_of = vec![0u32; n];
    for j in 0..m.total_posts() {
        let id = m.post_id(j)?;
        let ids = id.to_string();
        let mut rng = root.fork(L_POSTS, j);
        let author = rng.below(m.users);
        if let Some(count) = posts_of.get_mut(usize::try_from(author).unwrap_or(0)) {
            *count += 1;
        }
        let reel = m.is_reel(j);
        let published = at(m.start_ms + i64::try_from(j).unwrap_or(0) * m.step_ms);
        let caption = format!("bench post {j}");
        put(
            sink,
            Table::Posts,
            &[
                &ids,
                &ids,
                &user_id(author).to_string(),
                if reel { "3" } else { "1" },
                "1",
                &caption,
                &published,
                &published,
            ],
        )?;
        let pool_at = if reel {
            IMAGE_POOL + j % VIDEO_POOL
        } else {
            j % IMAGE_POOL
        };
        let media = pool_ids
            .get(usize::try_from(pool_at).unwrap_or(0))
            .copied()
            .unwrap_or(0);
        put(sink, Table::PostMedia, &[&ids, "0", &media.to_string()])?;
        let (likes, comments, views, done) =
            (rng.below(50), rng.below(10), rng.below(500), rng.below(100));
        put(
            sink,
            Table::PostCounters,
            &[
                &ids,
                &likes.to_string(),
                &comments.to_string(),
                &views.to_string(),
                &done.to_string(),
            ],
        )?;
    }

    // Counters, sessions and the password of the login users.
    let mut tokens = Vec::with_capacity(n);
    for i in 0..n {
        let uid = user_id(i as u64);
        let (posts, ers, ing) = (
            posts_of.get(i).copied().unwrap_or(0),
            followers.get(i).copied().unwrap_or(0),
            following.get(i).copied().unwrap_or(0),
        );
        put(
            sink,
            Table::UserCounters,
            &[
                &uid.to_string(),
                &posts.to_string(),
                &ers.to_string(),
                &ing.to_string(),
            ],
        )?;
        let tok = token(seed, i as u64);
        let hash = bytea(&Sha256::digest(tok.as_bytes()));
        put(
            sink,
            Table::Sessions,
            &[
                &session_id(i as u64).to_string(),
                &uid.to_string(),
                &hash,
                "2100-01-01 00:00:00+00",
                "sn-bench",
            ],
        )?;
        tokens.push(TokenRow {
            index: i as u64,
            user_id: uid,
            token: tok,
            following: ing,
            followers: ers,
        });
    }
    for i in 0..m.login_users {
        put(
            sink,
            Table::PasswordCredentials,
            &[&user_id(i).to_string(), phc],
        )?;
    }
    let publishers = publishers
        .into_iter()
        .filter_map(|(idx, media_ids)| {
            let t = tokens.get(idx)?;
            Some(Publisher {
                user_id: t.user_id,
                token: t.token.clone(),
                followers: t.followers,
                media_ids,
            })
        })
        .collect();
    let followees = Followees::of(&following, m.cohort_start);
    Ok(Dataset {
        manifest: m,
        tokens,
        publishers,
        followees,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};

    use sha2::{Digest, Sha256};

    use super::*;
    use crate::util::{sha256_hex, token};

    /// A sink that keeps every row, for the checks below, and a running hash of all of them.
    #[derive(Default)]
    struct Collect {
        rows: BTreeMap<Table, Vec<String>>,
        hash: Sha256,
    }

    impl Sink for Collect {
        fn row(&mut self, table: Table, row: &str) -> Result<(), String> {
            self.hash.update((table as u8).to_le_bytes());
            self.hash.update(row.as_bytes());
            self.hash.update(b"\n");
            self.rows.entry(table).or_default().push(row.to_owned());
            Ok(())
        }
    }

    impl Collect {
        fn digest(&self) -> String {
            sha256_hex(&self.hash.clone().finalize())
        }
        fn count(&self, t: Table) -> usize {
            self.rows.get(&t).map_or(0, Vec::len)
        }
        fn cols(&self, t: Table) -> Vec<Vec<&str>> {
            self.rows.get(&t).map_or_else(Vec::new, |r| {
                r.iter().map(|l| l.split('\t').collect()).collect()
            })
        }
    }

    fn args(users: u64, posts: u64, reels: u64) -> Seed {
        Seed {
            db: String::new(),
            users,
            zipf: 1.1,
            mean_follows: 8,
            posts,
            reels,
            days: 30,
            end_date: "2026-12-01".to_owned(),
            max_followers: 25,
            cohort_follows: 12,
            cohort_users: Some(5),
            login_users: 10,
            publishers: 3,
        }
    }

    const PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

    fn run(a: &Seed, seed: u64) -> (Collect, Dataset) {
        let mut sink = Collect::default();
        let set = generate(a, seed, PHC, &mut sink).unwrap();
        (sink, set)
    }

    #[test]
    fn seed_is_deterministic() {
        let a = args(60, 300, 20);
        let (one, set_one) = run(&a, 1);
        let (two, set_two) = run(&a, 1);
        assert_eq!(
            one.digest(),
            two.digest(),
            "the same seed gave different rows"
        );
        assert_eq!(set_one.tokens, set_two.tokens);
        assert_eq!(set_one.publishers, set_two.publishers);
        assert_eq!(set_one.manifest, set_two.manifest);
        assert!(one.count(Table::Follows) > 100, "the graph is empty");
        let (other, _) = run(&a, 2);
        assert_ne!(one.digest(), other.digest(), "the seed changed nothing");
    }

    /// The rows each generator drew, for the tests below that vary only the seed.
    fn bigger_cap(users: u64) -> Seed {
        Seed {
            max_followers: 50_000,
            ..args(users, 300, 20)
        }
    }

    #[test]
    fn the_posts_generator_draws_on_the_seed() {
        let (one, _) = run(&args(60, 300, 20), 1);
        let (two, _) = run(&args(60, 300, 20), 2);
        let authors = |c: &Collect| -> Vec<String> {
            c.cols(Table::Posts)
                .iter()
                .map(|r| r[2].to_owned())
                .collect()
        };
        let moved = authors(&one)
            .iter()
            .zip(authors(&two))
            .filter(|(a, b)| *a != b)
            .count();
        assert!(
            moved > 250,
            "only {moved} of 320 authors changed with the seed"
        );
        assert_ne!(
            one.rows[&Table::PostCounters],
            two.rows[&Table::PostCounters],
            "the counters of the posts ignore the seed"
        );
    }

    #[test]
    fn the_dataset_reports_the_mean_followees_overall_and_outside_the_cohort() {
        let (c, set) = run(&args(200, 300, 20), 1);
        let f = set.followees;
        // The tokens of the cohort say how many users it holds and what they follow.
        assert_eq!(f.cohort_users, 5);
        let rows = c.count(Table::Follows) as f64;
        assert!((f.overall_mean - rows / 200.0).abs() < 1e-9, "{f:?}");
        let cohort: f64 = set
            .tokens
            .iter()
            .filter(|t| t.index >= 195)
            .map(|t| f64::from(t.following))
            .sum();
        assert!(
            (f.non_cohort_mean - (rows - cohort) / 195.0).abs() < 1e-9,
            "{f:?}"
        );
        // With a cohort that follows far more than the flag, the overall mean is the larger.
        assert!(f.overall_mean > f.non_cohort_mean, "{f:?}");
    }

    #[test]
    fn the_follows_generator_draws_on_the_seed() {
        // With no follower cap in play a user follows exactly the number drawn for them, so
        // the counts depend on the follows stream alone, not on who is popular.
        let followed = |seed: u64| -> BTreeMap<String, usize> {
            let (c, _) = run(&bigger_cap(60), seed);
            let mut by: BTreeMap<String, usize> = BTreeMap::new();
            for r in c.cols(Table::Follows) {
                *by.entry(r[0].to_owned()).or_default() += 1;
            }
            by
        };
        let (one, two) = (followed(1), followed(2));
        let moved = one.iter().filter(|(k, n)| two.get(*k) != Some(n)).count();
        assert!(
            moved > 30,
            "only {moved} of 60 followee counts changed with the seed"
        );
    }

    #[test]
    fn the_popularity_permutation_draws_on_the_seed() {
        // Rank 0 is the most followed user. If the permutation ignored the seed it would be
        // the same user whatever the seed; across eight seeds it is not.
        let mut heads = HashSet::new();
        for seed in 1..=8 {
            let (c, _) = run(&bigger_cap(60), seed);
            let mut followers: BTreeMap<String, u32> = BTreeMap::new();
            for r in c.cols(Table::Follows) {
                *followers.entry(r[1].to_owned()).or_default() += 1;
            }
            let head = followers
                .iter()
                .max_by_key(|(id, n)| (**n, std::cmp::Reverse((*id).clone())))
                .map(|(id, _)| id.clone());
            heads.extend(head);
        }
        assert!(
            heads.len() >= 3,
            "the most followed user was one of {} in eight seeds",
            heads.len()
        );
    }

    #[test]
    fn every_row_has_as_many_fields_as_its_table_has_columns() {
        let (c, _) = run(&args(60, 300, 20), 1);
        for t in Table::ALL {
            let want = t.columns().split(',').count();
            assert!(c.count(t) > 0, "{} has no rows", t.name());
            for row in c.rows.get(&t).unwrap() {
                assert_eq!(row.split('\t').count(), want, "{}: {row}", t.name());
            }
        }
    }

    #[test]
    fn row_counts_follow_the_arguments() {
        let (c, set) = run(&args(60, 300, 20), 1);
        assert_eq!(c.count(Table::Users), 60);
        assert_eq!(c.count(Table::UserCounters), 60);
        assert_eq!(c.count(Table::Sessions), 60);
        assert_eq!(c.count(Table::PasswordCredentials), 10);
        assert_eq!(c.count(Table::Posts), 320);
        assert_eq!(c.count(Table::PostCounters), 320);
        assert_eq!(c.count(Table::PostMedia), 320);
        assert_eq!(set.tokens.len(), 60);
        assert_eq!(set.publishers.len(), 3);
        assert_eq!(set.manifest.photos + set.manifest.reels, 320);
        let reels = c.cols(Table::Posts).iter().filter(|r| r[3] == "3").count();
        assert_eq!(reels, 20);
    }

    #[test]
    fn the_follow_graph_has_the_shape_asked_for() {
        let (c, set) = run(&args(200, 100, 0), 3);
        let follows = c.cols(Table::Follows);
        let mut pairs = HashSet::new();
        let mut followers: BTreeMap<&str, u32> = BTreeMap::new();
        for r in &follows {
            assert_ne!(r[0], r[1], "a user follows themselves");
            assert!(pairs.insert((r[0], r[1])), "a pair is written twice");
            *followers.entry(r[1]).or_default() += 1;
        }
        assert!(
            followers.values().all(|n| *n <= 25),
            "a user is past the follower cap"
        );
        // Popularity is skewed: the best followed user has several times the median.
        let mut counts: Vec<u32> = followers.values().copied().collect();
        counts.sort_unstable();
        assert!(counts.last().unwrap() >= &(counts[counts.len() / 2] * 3));
        // The mean follows per user is near the argument (the cohort adds a little).
        let mean = follows.len() as f64 / 200.0;
        assert!((6.0..=11.0).contains(&mean), "mean follows {mean}");
        // The cohort follows exactly the number asked for, and the token rows say so.
        let cohort: Vec<_> = set.tokens.iter().filter(|t| t.index >= 195).collect();
        assert_eq!(cohort.len(), 5);
        assert!(cohort.iter().all(|t| t.following == 12));
        let rows: u32 = set.tokens.iter().map(|t| t.following).sum();
        assert_eq!(rows as usize, follows.len());
        let got: u32 = set.tokens.iter().map(|t| t.followers).sum();
        assert_eq!(got as usize, follows.len());
    }

    #[test]
    fn posts_are_ordered_in_time_and_in_id() {
        let (c, set) = run(&args(40, 500, 50), 1);
        let posts = c.cols(Table::Posts);
        let ids: Vec<i64> = posts.iter().map(|r| r[0].parse().unwrap()).collect();
        assert!(
            ids.windows(2).all(|w| w[0] < w[1]),
            "post ids do not increase"
        );
        assert_eq!(
            posts.iter().map(|r| r[0]).collect::<HashSet<_>>().len(),
            550
        );
        // feed_id is the id, published_at runs from the first day to the end date.
        assert!(posts.iter().all(|r| r[0] == r[1]));
        assert!(
            posts[0][6].starts_with("2026-11-01"),
            "first post at {}",
            posts[0][6]
        );
        assert!(posts[549][6].starts_with("2026-11-30") || posts[549][6].starts_with("2026-12-01"));
        let m = &set.manifest;
        assert_eq!(sn_core::Id::from_i64(ids[0]).unix_ms(), m.start_ms);
    }

    #[test]
    fn a_session_row_holds_the_hash_of_the_published_token() {
        let (c, set) = run(&args(20, 50, 0), 7);
        let sessions = c.cols(Table::Sessions);
        let want = crate::util::bytea(&sha2::Sha256::digest(token(7, 4).as_bytes()));
        assert_eq!(sessions[4][2], want);
        assert_eq!(set.tokens[4].token, token(7, 4));
        assert_eq!(sessions[4][1], set.tokens[4].user_id.to_string());
    }

    #[test]
    fn the_publishers_are_the_best_followed_users_with_their_own_media() {
        let (c, set) = run(&args(80, 100, 0), 5);
        let best = set.tokens.iter().map(|t| t.followers).max().unwrap();
        assert_eq!(set.publishers[0].followers, best);
        assert!(
            set.publishers
                .windows(2)
                .all(|w| w[0].followers >= w[1].followers)
        );
        assert!(set.publishers.iter().all(|p| p.media_ids.len() == 10));
        let owners: HashSet<String> = c
            .cols(Table::MediaAssets)
            .iter()
            .filter(|r| {
                set.publishers
                    .iter()
                    .any(|p| p.media_ids.contains(&r[0].parse().unwrap()))
            })
            .map(|r| r[1].to_owned())
            .collect();
        assert_eq!(owners.len(), 3);
    }

    #[test]
    fn a_span_before_the_id_epoch_is_refused() {
        let mut a = args(10, 10, 0);
        a.end_date = "2026-01-10".to_owned();
        a.days = 365;
        let err = layout(&a, 1).unwrap_err();
        assert!(err.contains("2026-01-01"), "{err}");
    }
}
