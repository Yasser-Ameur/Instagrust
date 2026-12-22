//! Stage 2 ranking of the ranked feeds (DESIGN 4.8.5, 4.7.3): a learned score per candidate, a
//! cap on one author and a floor for fresh posts. Nothing here reads a database or decides who
//! may see a post: the feed filters what this module orders, after it, by the code every mode
//! uses.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use sn_core::{Id, RankConfig};
use sn_rank::{
    Event, EventScorers, ExactIndex, LightGbmModel, RankError, Ranked, Ranker, Retriever, Scorer,
    ValueModel, VectorSet,
};

/// How many candidates one request ranks: the timeline capacity of DESIGN 4.7.1. A viewer's
/// candidates beyond it keep their feed order after the ranked ones.
pub const HEAD: usize = 300;
/// How many nearest items of the viewer's vector the reels add to the candidates.
pub const NEIGHBOURS: usize = 100;
/// No author holds more than `AUTHOR_MAX` places in any run of `AUTHOR_WINDOW` places.
pub const AUTHOR_WINDOW: usize = 10;
pub const AUTHOR_MAX: usize = 3;
/// A post younger than `FRESH_HOURS` is fresh, and every run of `AUTHOR_WINDOW` places holds at
/// least `FRESH_SLOTS` of them while the candidates have that many.
pub const FRESH_HOURS: f64 = 24.0;
pub const FRESH_SLOTS: usize = 3;

/// The loaded model of stage 2.
pub struct Stage2 {
    pub(crate) ranker: Ranker,
    pub(crate) retriever: Option<Retriever>,
    pub(crate) budget: Duration,
    pub(crate) model: Arc<str>,
    /// The oldest modification time of the files this was loaded from, and how long they may be
    /// used: none for a stage 2 built from parts, which never runs out.
    dated: Option<(SystemTime, Duration)>,
}

/// FNV-1a over the bytes the model is made of, so the version logged with an impression changes
/// when a weight or a model file does.
fn fnv(hash: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *hash ^= u64::from(*b);
        *hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
}

/// A file dated further ahead than this has an age nobody can know, so the load refuses it. A
/// date ahead by no more than this is clock drift between machines, and counts as now.
const FUTURE_SLACK: Duration = Duration::from_secs(300);

/// The oldest modification time of `files`, and an error when that is `days` days or more before
/// `now`. The operator declares how long the files made from the records are kept
/// (`rank.records_days`), and a server that used older ones would keep ranking by what the notice
/// says is gone. A file that cannot be read is an error of its own, as it is when the model is
/// loaded, and so is one dated more than five minutes ahead. A file dated ahead by less than that
/// is taken as dated `now`.
fn refuse_stale(
    files: &[PathBuf],
    days: u32,
    now: SystemTime,
) -> Result<Option<SystemTime>, RankError> {
    let mut oldest: Option<(SystemTime, &PathBuf)> = None;
    for path in files {
        let dated = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map_err(|e| RankError::Io(format!("{}: {e}", path.display())))?;
        if dated
            .duration_since(now)
            .is_ok_and(|ahead| ahead > FUTURE_SLACK)
        {
            return Err(RankError::Config(format!(
                "{} is dated more than five minutes in the future, so its age is unknown",
                path.display()
            )));
        }
        let at = dated.min(now);
        if oldest.is_none_or(|(o, _)| at < o) {
            oldest = Some((at, path));
        }
    }
    let Some((oldest, path)) = oldest else {
        return Ok(None);
    };
    if expired_at(oldest, limit(days), now) {
        let age = now.duration_since(oldest).unwrap_or(Duration::ZERO);
        return Err(RankError::Stale(format!(
            "{} is not younger than rank.records_days ({days} {}): it is {} hours old",
            path.display(),
            if days == 1 { "day" } else { "days" },
            age.as_secs() / 3_600
        )));
    }
    Ok(Some(oldest))
}

fn limit(days: u32) -> Duration {
    Duration::from_secs(u64::from(days) * 86_400)
}

/// Whether files whose oldest one is dated `oldest` have reached `limit` by `now`. Exactly at the
/// limit counts as past it.
fn expired_at(oldest: SystemTime, limit: Duration, now: SystemTime) -> bool {
    now.duration_since(oldest).is_ok_and(|age| age >= limit)
}

fn config(text: &str) -> RankError {
    RankError::Config(text.to_owned())
}

/// The event as the training recipe names its model file (`crates/sn-eval/recipe/train.sh`, which
/// uses the label names of `sn-eval export-features`): past tense for the three that differ from
/// the key of `[rank.value_model]`.
fn file_event(e: Event) -> &'static str {
    match e {
        Event::Completion => "completed",
        Event::Share => "shared",
        Event::Comment => "commented",
        other => other.key(),
    }
}

impl Stage2 {
    /// A stage 2 from parts: the ranker, the retrieval of nearest items (none when no vector
    /// files exist), what one request may spend and the version logged with its impressions.
    pub fn new(
        ranker: Ranker,
        retriever: Option<Retriever>,
        budget: Duration,
        model: impl AsRef<str>,
    ) -> Stage2 {
        Stage2 {
            ranker,
            retriever,
            budget,
            model: Arc::from(model.as_ref()),
            dated: None,
        }
    }

    /// This stage 2 with the date of its oldest file and the time files may be used, so
    /// `expired` can tell when it must stop.
    #[must_use]
    pub fn dated(mut self, oldest: SystemTime, limit: Duration) -> Stage2 {
        self.dated = Some((oldest, limit));
        self
    }

    /// Whether the oldest file this was loaded from is, at `now`, as old as `rank.records_days`
    /// allows. It reads no file: the date was taken at load.
    pub fn expired(&self, now: SystemTime) -> bool {
        self.dated
            .is_some_and(|(oldest, limit)| expired_at(oldest, limit, now))
    }

    /// Reads the files of `[rank]` once, at start (the feed then checks their age on every
    /// request, `Feed::stage2_in_use`): the value model, one `model_<event>.txt` for
    /// each event whose weight is not 0, and both vector files. Every
    /// failure is an error and none is partial; the server then serves the plain feeds. Files
    /// whose oldest modification time is `rank.records_days` old or more are refused with
    /// `RankError::Stale`.
    pub fn load(cfg: &RankConfig) -> Result<Stage2, RankError> {
        Stage2::load_at(cfg, SystemTime::now())
    }

    /// `load` with the clock given, which is how the age of the files is tested.
    pub fn load_at(cfg: &RankConfig, now: SystemTime) -> Result<Stage2, RankError> {
        let w = cfg
            .value_model
            .ok_or_else(|| config("[rank.value_model] is not set"))?;
        let value = ValueModel::new(&[
            (Event::Completion, w.completion),
            (Event::Rewatch, w.rewatch),
            (Event::Share, w.share),
            (Event::Comment, w.comment),
            (Event::Save, w.save),
            (Event::FastSkip, w.fast_skip),
            (Event::NotInterested, w.not_interested),
        ])?;
        if cfg.model_dir.trim().is_empty() {
            return Err(config("rank.model_dir is not set"));
        }
        let dir = Path::new(&cfg.model_dir);
        let days = cfg
            .records_days
            .ok_or_else(|| config("rank.records_days is not set"))?;
        let mut files: Vec<PathBuf> = Event::ALL
            .into_iter()
            .filter(|&e| value.weight(e) != 0.0)
            .map(|e| dir.join(format!("model_{}.txt", file_event(e))))
            .collect();
        files.extend(
            ["user_vectors.snv", "item_vectors.snv"]
                .map(|name| dir.join(name))
                .into_iter()
                .filter(|path| path.exists()),
        );
        let oldest = refuse_stale(&files, days, now)?;
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut scorers = EventScorers::new();
        for e in Event::ALL {
            fnv(&mut hash, &value.weight(e).to_le_bytes());
            if value.weight(e) == 0.0 {
                continue;
            }
            let path = dir.join(format!("model_{}.txt", file_event(e)));
            let model = LightGbmModel::load(&path)?;
            if model.n_features() != sn_events::FEATURES_V1.len() {
                return Err(RankError::Model(format!(
                    "{} takes {} features, FEATURES_V1 has {}",
                    path.display(),
                    model.n_features(),
                    sn_events::FEATURES_V1.len()
                )));
            }
            // The file was just read whole and is within the cap `load` enforces.
            let bytes = std::fs::read(&path).map_err(|e| RankError::Io(e.to_string()))?;
            fnv(&mut hash, &bytes);
            scorers = scorers.with(e, Box::new(model));
        }
        let ranker = Ranker::new(value, scorers)?;
        let users = dir.join("user_vectors.snv");
        let items = dir.join("item_vectors.snv");
        let retriever = match (users.exists(), items.exists()) {
            (true, true) => Some(Retriever::new(
                VectorSet::load(&users)?,
                Box::new(ExactIndex::new(VectorSet::load(&items)?)),
            )?),
            (false, false) => {
                return Err(config(
                    "user_vectors.snv and item_vectors.snv are not in rank.model_dir, and the \
                     profile of the Reels needs them",
                ));
            }
            _ => return Err(config("only one of the two vector files exists")),
        };
        let stage2 = Stage2::new(
            ranker,
            retriever,
            Duration::from_millis(cfg.budget_ms),
            format!("ranked-{:08x}", hash & 0xffff_ffff),
        );
        Ok(match oldest {
            Some(oldest) => stage2.dated(oldest, limit(days)),
            None => stage2,
        })
    }

    /// The model version of the impressions this stage 2 orders, `ranked-<hash>`.
    pub fn model_version(&self) -> &str {
        &self.model
    }

    /// The nearest items of the viewer's vector; none for a viewer without one.
    /// The scan reads its flag every `sn_rank::SCAN_CHUNK` rows and gives up once it is set, so
    /// one that outlives the budget does at most one chunk more.
    pub(crate) fn neighbours(&self, viewer: Id, stop: &AtomicBool) -> Vec<Id> {
        self.retriever
            .as_ref()
            .and_then(|r| r.for_viewer_until(viewer, NEIGHBOURS, stop))
            .map(|n| n.neighbours.into_iter().map(|x| x.id).collect())
            .unwrap_or_default()
    }
}

/// A ranked post and whether it is fresh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub ranked: Ranked,
    pub fresh: bool,
}

/// The order of `ranked`, already in score order, after the cap on one author and the floor for
/// fresh posts (DECISIONS Revision 82). Each place takes the best ranked post left that
///
/// - is fresh, when the run of `AUTHOR_WINDOW` places this one belongs to is short of its
///   `FRESH_SLOTS` fresh posts by as many as it has places left and a fresh post remains,
/// - is by another author than the place before,
/// - and whose author holds fewer than `AUTHOR_MAX` of the last `AUTHOR_WINDOW` places.
///
/// A rule that no remaining post can meet gives way, the floor last: one author alone is served
/// in score order. The order depends on the input order and nothing else.
pub fn shape(mut rest: Vec<Slot>) -> Vec<Slot> {
    let mut out: Vec<Slot> = Vec::with_capacity(rest.len());
    while !rest.is_empty() {
        let place = out.len();
        let at = place % AUTHOR_WINDOW;
        let run = out.get(place - at..).unwrap_or_default();
        let run_fresh = run.iter().filter(|s| s.fresh).count();
        let short = FRESH_SLOTS.saturating_sub(run_fresh);
        let must_be_fresh =
            short > 0 && short >= AUTHOR_WINDOW - at && rest.iter().any(|s| s.fresh);
        let previous = out.last().map(|s| s.ranked.author);
        let recent = out
            .get(place.saturating_sub(AUTHOR_WINDOW)..)
            .unwrap_or_default();
        let fits = |s: &Slot| !must_be_fresh || s.fresh;
        let apart = |s: &Slot| Some(s.ranked.author) != previous;
        let room = |s: &Slot| {
            recent
                .iter()
                .filter(|o| o.ranked.author == s.ranked.author)
                .count()
                < AUTHOR_MAX
        };
        let pick = rest
            .iter()
            .position(|s| fits(s) && apart(s) && room(s))
            .or_else(|| rest.iter().position(|s| fits(s) && apart(s)))
            .or_else(|| rest.iter().position(fits))
            .unwrap_or(0);
        out.push(rest.remove(pick));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(v: i64) -> Id {
        Id::from_i64(v)
    }

    /// Posts numbered from 1 in score order, with their authors and freshness.
    fn slots(rows: &[(i64, bool)]) -> Vec<Slot> {
        rows.iter()
            .enumerate()
            .map(|(i, (author, fresh))| Slot {
                ranked: Ranked {
                    post: id(1000 + i64::try_from(i).unwrap()),
                    author: id(*author),
                    score: 100.0 - i as f64,
                },
                fresh: *fresh,
            })
            .collect()
    }

    fn authors(out: &[Slot]) -> Vec<i64> {
        out.iter().map(|s| s.ranked.author.as_i64()).collect()
    }

    fn posts(out: &[Slot]) -> Vec<i64> {
        out.iter().map(|s| s.ranked.post.as_i64()).collect()
    }

    #[test]
    fn nothing_to_move_keeps_the_score_order() {
        let input = slots(&[(1, false), (2, false), (3, false), (1, false), (2, false)]);
        assert_eq!(posts(&shape(input.clone())), posts(&input));
        assert!(shape(Vec::new()).is_empty());
    }

    #[test]
    fn an_author_holds_at_most_three_places_in_any_run_of_ten() {
        // five posts of author 1 on top, then fifteen of five others
        let mut rows: Vec<(i64, bool)> = (0..5).map(|_| (1, false)).collect();
        rows.extend((0..15).map(|i| (2 + i % 5, false)));
        let out = shape(slots(&rows));
        assert_eq!(out.len(), 20, "nothing is dropped");
        assert_ne!(
            posts(&out)[..5],
            posts(&slots(&rows))[..5],
            "the five of author 1 do not hold the first five places"
        );
        let a = authors(&out);
        for start in 0..=(a.len() - AUTHOR_WINDOW) {
            let run = &a[start..start + AUTHOR_WINDOW];
            for author in 1..=6 {
                let n = run.iter().filter(|x| **x == author).count();
                assert!(n <= AUTHOR_MAX, "author {author} holds {n} in {run:?}");
            }
        }
    }

    #[test]
    fn the_cap_gives_way_when_no_other_author_is_left() {
        // one author only: everything is served, in score order
        let input = slots(&[(1, false); 6]);
        assert_eq!(posts(&shape(input.clone())), posts(&input));
    }

    #[test]
    fn no_two_neighbours_share_an_author_while_another_is_available() {
        // the ranker's own rerank leaves no pair; the cap and the floor do not make one
        let rows: Vec<(i64, bool)> = (0..30).map(|i| (1 + i % 4, i % 7 == 0)).collect();
        let out = shape(slots(&rows));
        let a = authors(&out);
        for w in a.windows(2) {
            assert_ne!(w[0], w[1], "{a:?}");
        }
        // five of one author on top: the cap spreads them and none lands beside another
        let mut rows: Vec<(i64, bool)> = (0..5).map(|_| (1, false)).collect();
        rows.extend((0..15).map(|i| (2 + i % 5, false)));
        let a = authors(&shape(slots(&rows)));
        for w in a.windows(2) {
            assert_ne!(w[0], w[1], "{a:?}");
        }
    }

    #[test]
    fn a_run_of_ten_holds_three_fresh_posts_when_they_exist() {
        // twenty old posts of score order, six fresh ones at the very bottom
        let mut rows: Vec<(i64, bool)> = (0..20).map(|i| (10 + i % 6, false)).collect();
        rows.extend((0..6).map(|i| (30 + i, true)));
        let out = shape(slots(&rows));
        for block in out.chunks(AUTHOR_WINDOW).take(2) {
            let n = block.iter().filter(|s| s.fresh).count();
            assert!(n >= FRESH_SLOTS, "{n} fresh in {:?}", posts(block));
        }
        assert_eq!(out.len(), 26);
    }

    #[test]
    fn fewer_fresh_posts_than_the_floor_are_all_placed_early_enough() {
        let mut rows: Vec<(i64, bool)> = (0..12).map(|i| (10 + i % 6, false)).collect();
        rows.push((50, true));
        let out = shape(slots(&rows));
        let at = out.iter().position(|s| s.fresh).unwrap();
        assert!(at < AUTHOR_WINDOW, "the only fresh post is at {at}");
    }

    #[test]
    fn the_same_posts_in_any_input_order_after_scoring_give_one_order() {
        let rows: Vec<(i64, bool)> = (0..40).map(|i| (1 + i % 7, i % 9 == 0)).collect();
        let input = slots(&rows);
        let once = shape(input.clone());
        assert_eq!(once, shape(input.clone()), "a second call");
        let mut rev = input.clone();
        rev.reverse();
        rev.sort_by(|a, b| {
            b.ranked
                .score
                .total_cmp(&a.ranked.score)
                .then(a.ranked.post.cmp(&b.ranked.post))
        });
        assert_eq!(
            once,
            shape(rev),
            "the ranker's own tie rule already fixed the input"
        );
        let mut all = posts(&once);
        all.sort_unstable();
        let mut want = posts(&input);
        want.sort_unstable();
        assert_eq!(all, want, "a permutation");
    }
}
