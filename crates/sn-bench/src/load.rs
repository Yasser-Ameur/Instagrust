//! The HTTP load scenarios: feed (P1, P2), like (P4), login (P9) and publish (P3).
//!
//! Each builds the list of who asks for what before the run, from the dataset files and the
//! seed, so the open loop itself does no work between due times beyond sending.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyper::Method;
use serde_json::{Value, json};

use crate::cli::{Common, Feed};
use crate::dataset::{self, Loaded};
use crate::http::Client;
use crate::openloop::{self, Outcome, Plan, count_for};
use crate::results::{self, Report};
use crate::rng::Rng;
use crate::seed::{LOGIN_PASSWORD, username};
use crate::sysproc;

/// What every scenario needs from the command line.
pub struct Env {
    pub common: Common,
    pub argv: Vec<String>,
}

const DEFAULT_ORIGIN: &str = "https://app.example.org";
const L_VIEWER: u64 = 11;
const L_POST: u64 = 12;
const L_USERS: u64 = 13;

/// `--origin`, else the `public_origin` of `deploy/bench.toml` when it can be read, else the
/// value that file has. The server refuses a write whose Origin is not its own.
pub fn origin_of(common: &Common) -> String {
    if let Some(origin) = &common.origin {
        return origin.clone();
    }
    std::fs::read_to_string("deploy/bench.toml")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|l| {
                let (key, value) = l.split_once('=')?;
                (key.trim() == "public_origin").then(|| value.trim().trim_matches('"').to_owned())
            })
        })
        .unwrap_or_else(|| DEFAULT_ORIGIN.to_owned())
}

pub fn load_dataset(env: &Env, name: &str) -> Result<Loaded, String> {
    dataset::read(&dataset::resolve(name, &env.common.data_dir))
}

/// Who asks for request `i`: during the warm-up any user, drawn uniformly; after it only the
/// users the warm-up drew ("viewers drawn uniformly from users active in the warm-up").
pub fn plan_viewers(users: usize, warmup_requests: u64, total: u64, seed: u64) -> Vec<usize> {
    let root = Rng::new(seed);
    let mut out = Vec::with_capacity(usize::try_from(total).unwrap_or(0));
    for i in 0..warmup_requests.min(total) {
        out.push(root.fork(L_VIEWER, i).below(users as u64) as usize);
    }
    let mut active = out.clone();
    active.sort_unstable();
    active.dedup();
    if active.is_empty() {
        active = (0..users).collect();
    }
    for i in warmup_requests..total {
        let pick = root.fork(L_VIEWER, i).below(active.len() as u64) as usize;
        out.push(active.get(pick).copied().unwrap_or(0));
    }
    out
}

/// `total` users, each used once before any is used twice, so per user rate limits see the
/// requests spread as widely as the dataset allows.
pub fn spread_users(users: usize, total: u64, seed: u64) -> Vec<usize> {
    let mut rng = Rng::new(seed).fork(L_USERS, 0);
    let mut order: Vec<usize> = (0..users).collect();
    let mut out = Vec::with_capacity(usize::try_from(total).unwrap_or(0));
    while (out.len() as u64) < total {
        rng.shuffle(&mut order);
        out.extend(
            order
                .iter()
                .take(usize::try_from(total).unwrap_or(0) - out.len()),
        );
    }
    out
}

/// How a run ended, for the exit code: 0 clean, 2 some request failed, 3 the schedule was not
/// kept. A run that did both is 3, because then the rate in its title is not the rate it ran at.
/// 1 is an error that stopped the run before it had a result, and 64 a bad command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Errors,
    Behind,
}

impl Verdict {
    pub fn exit_code(self) -> u8 {
        match self {
            Verdict::Clean => 0,
            Verdict::Errors => 2,
            Verdict::Behind => 3,
        }
    }
}

impl From<bool> for Verdict {
    fn from(clean: bool) -> Verdict {
        if clean {
            Verdict::Clean
        } else {
            Verdict::Errors
        }
    }
}

/// Writes the result folder and prints the sentence. Returns how the run ended.
#[allow(
    clippy::too_many_arguments,
    reason = "one call site per scenario, each naming its own conditions"
)]
pub async fn finish(
    env: &Env,
    default_id: &str,
    label: &str,
    plan: &Plan,
    out: Outcome,
    dataset: Value,
    mut extra: Value,
    conditions: &str,
    db_url: Option<&str>,
) -> Result<Verdict, String> {
    let pace = out.pace.clone();
    let behind = results::behind_text(&pace);
    let verdict = if behind.is_some() {
        Verdict::Behind
    } else {
        Verdict::from(out.errors == 0)
    };
    if let Some(map) = extra.as_object_mut() {
        map.insert("dataset".to_owned(), dataset);
        map.insert("ok".to_owned(), json!(out.ok));
        map.insert("errors".to_owned(), json!(out.errors));
        map.insert("first_errors".to_owned(), json!(out.first_errors));
        map.insert("timed_out".to_owned(), json!(out.timed_out));
        map.insert(
            "timeout_ms".to_owned(),
            json!(plan.timeout.as_secs_f64() * 1000.0),
        );
        map.insert("warmup_requests".to_owned(), json!(out.warmup_requests));
        // The rate asked for, then what the tool achieved over the measured window.
        map.insert("rate_per_s".to_owned(), json!(plan.rate));
        map.insert("achieved_send_rate_per_s".to_owned(), json!(pace.send_rate));
        map.insert(
            "achieved_completion_rate_per_s".to_owned(),
            json!(pace.completion_rate),
        );
        map.insert("measured_requests".to_owned(), json!(pace.measured));
        map.insert("elapsed_s".to_owned(), json!(pace.elapsed.as_secs_f64()));
        map.insert("planned_s".to_owned(), json!(pace.planned.as_secs_f64()));
        map.insert(
            "max_send_lag_ms".to_owned(),
            json!(pace.max_send_lag.as_secs_f64() * 1000.0),
        );
        map.insert("behind_schedule".to_owned(), json!(behind.is_some()));
        map.insert("behind_schedule_reason".to_owned(), json!(pace.behind));
        map.insert("connections".to_owned(), json!(plan.connections));
        map.insert(
            "max_dispatch_lag_ms".to_owned(),
            json!(out.max_dispatch_lag.as_secs_f64() * 1000.0),
        );
        map.insert(
            "method".to_owned(),
            json!("open loop; latency from the scheduled time"),
        );
    }
    let headline = results::run_sentence(label, &out.histogram, out.errors, conditions);
    let sentence = format!(
        "{headline}\n\n{}{}",
        results::pace_text(&pace),
        behind
            .as_ref()
            .map_or_else(String::new, |b| format!("\n\n{b}"))
    );
    let report = Report {
        id: env
            .common
            .id
            .clone()
            .unwrap_or_else(|| default_id.to_owned()),
        argv: env.argv.clone(),
        sentence: sentence.clone(),
        body: extra,
        // A run that had no success has no percentiles to keep.
        histogram: (out.ok > 0).then_some(out.histogram),
        failed_histogram: (out.errors > 0).then_some(out.failed),
        warmup: plan.warmup,
        duration: plan.duration,
    };
    let machine = results::machine_text(
        &results::postgres_version(db_url).await,
        Some(Path::new("deploy/bench.toml")),
    );
    let dir = results::write_today(Path::new(&env.common.results_dir), &report, &machine)?;
    println!("{headline}");
    println!("{}", results::pace_text(&pace));
    if let Some(behind) = &behind {
        println!("{behind}");
    }
    println!("result: {}", dir.display());
    if out.errors > 0 {
        println!(
            "ERRORS: {} of {} requests failed; first: {}",
            out.errors,
            out.errors + out.ok,
            out.first_errors.first().map_or("none kept", String::as_str)
        );
    }
    Ok(verdict)
}

fn dataset_json(set: &Loaded, name: &str) -> Value {
    json!({
        "name": name,
        "folder": set.dir.display().to_string(),
        "seed": set.manifest.seed,
        "users": set.manifest.users,
        "posts": set.manifest.total_posts(),
        "reels": set.manifest.reels,
        "days": set.manifest.days,
        "end_date": set.manifest.end_date,
    })
}

fn status_error(what: &str, status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    format!(
        "{what}: status {status} {}",
        text.chars().take(120).collect::<String>()
    )
}

/// The one answer of the home feed that counts as a success.
pub fn feed_accepts(status: u16) -> bool {
    status == 200
}

/// `PUT /posts/{id}/like` answers 204.
pub fn like_accepts(status: u16) -> bool {
    status == 204
}

/// DESIGN 3.7: a 200 or a 401, or a 429 once the hash queue is full, each within the limit.
/// Any other answer, a 500 or a 503 above all, is the server failing, not the limit holding.
pub fn login_accepts(status: u16) -> bool {
    matches!(status, 200 | 401 | 429)
}

/// `POST /posts` answers 201.
pub fn publish_accepts(status: u16) -> bool {
    status == 201
}

/// P1 and P2: `GET /api/v1/feed/home`.
pub async fn feed(env: &Env, f: &Feed) -> Result<Verdict, String> {
    let set = load_dataset(env, &f.dataset)?;
    let client =
        Arc::new(Client::new(&f.addr, &origin_of(&env.common)).with_timeout(env.common.timeout));
    let plan = Plan {
        rate: f.rate,
        warmup: if f.cold { Duration::ZERO } else { f.warmup },
        duration: f.duration,
        connections: env.common.connections,
        timeout: env.common.timeout,
    };
    let warmup_n = count_for(f.rate, plan.warmup);
    let total = warmup_n + count_for(f.rate, plan.duration);
    let viewers: Vec<usize> = if f.cold {
        // Each request is a viewer the server has not served: its first request, with 1,000 follows.
        let mut eligible: Vec<usize> = set
            .tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| u64::from(t.following) == f.follows)
            .map(|(i, _)| i)
            .collect();
        if (eligible.len() as u64) < total {
            return Err(format!(
                "the dataset has {} users who follow {}, and --rate {} for {:?} needs {total}; seed with a larger --cohort-users",
                eligible.len(),
                f.follows,
                f.rate,
                f.duration
            ));
        }
        Rng::new(env.common.seed)
            .fork(L_VIEWER, 0)
            .shuffle(&mut eligible);
        eligible.truncate(usize::try_from(total).unwrap_or(0));
        eligible
    } else {
        plan_viewers(set.tokens.len(), warmup_n, total, env.common.seed)
    };
    let tokens: Arc<Vec<String>> = Arc::new(
        viewers
            .iter()
            .filter_map(|i| set.tokens.get(*i).map(|t| t.token.clone()))
            .collect(),
    );
    let path = format!(
        "/api/v1/feed/{}?mode={}&limit=20{}",
        f.surface,
        f.mode,
        if f.sql_pull { "&path=sql-pull" } else { "" }
    );
    let out = openloop::run(&plan, move |i| {
        let (client, tokens, path) = (client.clone(), tokens.clone(), path.clone());
        async move {
            let token = tokens
                .get(usize::try_from(i).unwrap_or(usize::MAX))
                .ok_or("no viewer for this request")?;
            let reply = client.get(&path, Some(token)).await?;
            if feed_accepts(reply.status) {
                Ok(None)
            } else {
                Err(status_error("feed", reply.status, &reply.body))
            }
        }
    })
    .await;
    let id = if f.cold {
        "p2-feed-cold".to_owned()
    } else {
        format!(
            "p1-{}-{}{}",
            if f.surface == "home" { "feed" } else { "reels" },
            f.mode,
            if f.sql_pull { "-sql-pull" } else { "" }
        )
    };
    let conditions = format!(
        "asked for {} requests a second for {} s after {} s of warm-up, surface {}, mode {}{}, limit 20, at {}, dataset {}",
        f.rate,
        f.duration.as_secs(),
        plan.warmup.as_secs(),
        f.surface,
        f.mode,
        if f.cold {
            format!(", cold viewers following {}", f.follows)
        } else {
            String::new()
        },
        f.addr,
        f.dataset
    );
    let extra = json!({"scenario": "feed", "surface": f.surface, "mode": f.mode, "path": if f.sql_pull { "sql-pull" } else { "timeline" }, "cold": f.cold, "follows": f.follows, "addr": f.addr});
    finish(
        env,
        &id,
        if f.cold {
            "P2 cold home feed"
        } else {
            "P1 home feed"
        },
        &plan,
        out,
        dataset_json(&set, &f.dataset),
        extra,
        &conditions,
        f.db.as_deref(),
    )
    .await
}

/// P4: `PUT /api/v1/posts/{id}/like`.
pub async fn like(
    env: &Env,
    addr: &str,
    rate: u64,
    duration: Duration,
    warmup: Duration,
    name: &str,
    db: Option<&str>,
) -> Result<Verdict, String> {
    let set = load_dataset(env, name)?;
    let client =
        Arc::new(Client::new(addr, &origin_of(&env.common)).with_timeout(env.common.timeout));
    let plan = Plan {
        rate,
        warmup,
        duration,
        connections: env.common.connections,
        timeout: env.common.timeout,
    };
    let total = count_for(rate, warmup) + count_for(rate, duration);
    let users = spread_users(set.tokens.len(), total, env.common.seed);
    let posts = set.manifest.total_posts();
    if posts == 0 {
        return Err("the dataset has no posts to like".to_owned());
    }
    let root = Rng::new(env.common.seed);
    let targets: Vec<(String, String)> = (0..total)
        .map(|i| {
            let post = set.manifest.post_id(root.fork(L_POST, i).below(posts))?;
            let token = users
                .get(usize::try_from(i).unwrap_or(0))
                .and_then(|u| set.tokens.get(*u))
                .map(|t| t.token.clone())
                .unwrap_or_default();
            Ok((token, format!("/api/v1/posts/{post}/like")))
        })
        .collect::<Result<_, String>>()?;
    let targets = Arc::new(targets);
    let out = openloop::run(&plan, move |i| {
        let (client, targets) = (client.clone(), targets.clone());
        async move {
            let (token, path) = targets
                .get(usize::try_from(i).unwrap_or(usize::MAX))
                .ok_or("no target for this request")?;
            let reply = client
                .send_json(
                    Method::PUT,
                    path,
                    Some(token),
                    "{\"request_id\":null}".to_owned(),
                )
                .await?;
            if like_accepts(reply.status) {
                Ok(None)
            } else {
                Err(status_error("like", reply.status, &reply.body))
            }
        }
    })
    .await;
    let conditions = format!(
        "asked for {rate} likes a second for {} s at {addr}, dataset {name}, each from a user in turn on a post drawn uniformly",
        duration.as_secs()
    );
    let extra = json!({"scenario": "like", "addr": addr, "sse_counter_check": "not run"});
    finish(
        env,
        "p4-like",
        "P4 like",
        &plan,
        out,
        dataset_json(&set, name),
        extra,
        &conditions,
        db,
    )
    .await
}

/// P9: `POST /api/v1/auth/login/password`, from `users` seeded accounts in turn.
#[allow(clippy::too_many_arguments, reason = "the flags of the command")]
pub async fn login(
    env: &Env,
    addr: &str,
    rate: u64,
    duration: Duration,
    users: u64,
    name: &str,
    pid: Option<u32>,
    db: Option<&str>,
) -> Result<Verdict, String> {
    let set = load_dataset(env, name)?;
    if users == 0 || users > set.manifest.login_users {
        return Err(format!(
            "--users {users} but the dataset gave a password to {} users (seed --login-users)",
            set.manifest.login_users
        ));
    }
    let client =
        Arc::new(Client::new(addr, &origin_of(&env.common)).with_timeout(env.common.timeout));
    let plan = Plan {
        rate,
        warmup: Duration::ZERO,
        duration,
        connections: env.common.connections,
        timeout: env.common.timeout,
    };
    let statuses: Arc<Mutex<BTreeMap<u16, u64>>> = Arc::default();
    let rss_before = pid.and_then(sysproc::rss_kib);
    let seen = statuses.clone();
    let out = openloop::run(&plan, move |i| {
        let (client, seen) = (client.clone(), seen.clone());
        async move {
            let body =
                json!({"username": username(i % users), "password": LOGIN_PASSWORD}).to_string();
            let reply = client
                .send_json(Method::POST, "/api/v1/auth/login/password", None, body)
                .await?;
            *seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(reply.status)
                .or_default() += 1;
            // DESIGN 3.7: a 200 or a 401, or a 429 once the hash queue is full, each within the limit.
            if login_accepts(reply.status) {
                Ok(None)
            } else {
                Err(status_error("login", reply.status, &reply.body))
            }
        }
    })
    .await;
    let rss_after = pid.and_then(sysproc::rss_kib);
    let statuses = statuses.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let conditions = format!(
        "asked for {rate} sign ins a second for {} s from {users} seeded users at {addr}, dataset {name}",
        duration.as_secs()
    );
    let extra = json!({
        "scenario": "login", "addr": addr, "users": users, "statuses": statuses,
        "snd_rss_kib_before": rss_before, "snd_rss_kib_after": rss_after,
        "snd_rss_growth_kib": rss_before.zip(rss_after).map(|(b, a)| i128::from(a) - i128::from(b)),
    });
    finish(
        env,
        &format!("p9-login-{rate}"),
        "P9 sign in",
        &plan,
        out,
        dataset_json(&set, name),
        extra,
        &conditions,
        db,
    )
    .await
}

/// P3, the over the network half: `POST /api/v1/posts` by authors with at least `followers`
/// followers. One author may post 10 an hour under `deploy/bench.toml`, so the run spreads
/// its posts over as many authors as it needs, nearest to the follower count first.
pub async fn publish(
    env: &Env,
    addr: &str,
    followers: u64,
    rate: u64,
    duration: Duration,
    name: &str,
    db: Option<&str>,
) -> Result<Verdict, String> {
    let set = load_dataset(env, name)?;
    let mut eligible: Vec<_> = set
        .publishers
        .iter()
        .filter(|p| u64::from(p.followers) >= followers)
        .collect();
    eligible.sort_by_key(|p| (p.followers, p.user_id));
    let total = count_for(rate, duration);
    let per = crate::seed::PUBLISHER_MEDIA;
    let needed = total.div_ceil(per);
    if (eligible.len() as u64) < needed {
        return Err(format!(
            "{} authors with {followers} followers or more have media for {per} posts each; {total} posts need {needed} (seed with a larger --publishers)",
            eligible.len()
        ));
    }
    let calls: Vec<(String, String)> = (0..total)
        .filter_map(|i| {
            let p = eligible.get(usize::try_from(i / per).ok()?)?;
            let media = p.media_ids.get(usize::try_from(i % per).ok()?)?;
            Some((p.token.clone(), json!({"kind": "photo", "caption": format!("bench publish {i}"), "media_ids": [media.to_string()]}).to_string()))
        })
        .collect();
    let first = eligible.first().map(|p| p.followers);
    let client =
        Arc::new(Client::new(addr, &origin_of(&env.common)).with_timeout(env.common.timeout));
    let plan = Plan {
        rate,
        warmup: Duration::ZERO,
        duration,
        connections: env.common.connections,
        timeout: env.common.timeout,
    };
    let calls = Arc::new(calls);
    let out = openloop::run(&plan, move |i| {
        let (client, calls) = (client.clone(), calls.clone());
        async move {
            let (token, body) = calls
                .get(usize::try_from(i).unwrap_or(usize::MAX))
                .ok_or("no post for this request")?;
            let reply = client
                .send_json(Method::POST, "/api/v1/posts", Some(token), body.clone())
                .await?;
            if publish_accepts(reply.status) {
                Ok(None)
            } else {
                Err(status_error("publish", reply.status, &reply.body))
            }
        }
    })
    .await;
    let conditions = format!(
        "asked for {rate} posts a second for {} s by authors with at least {followers} followers at {addr}, dataset {name}; this is the request, not the fan-out of the cargo bench",
        duration.as_secs()
    );
    let extra = json!({"scenario": "publish", "addr": addr, "author_followers_min": followers, "authors": needed, "smallest_author_followers": first});
    finish(
        env,
        "p3-publish",
        "P3 publish",
        &plan,
        out,
        dataset_json(&set, name),
        extra,
        &conditions,
        db,
    )
    .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn after_the_warm_up_only_users_the_warm_up_drew_are_asked_for() {
        let v = plan_viewers(1_000, 200, 500, 3);
        assert_eq!(v.len(), 500);
        let warm: HashSet<usize> = v[..200].iter().copied().collect();
        assert!(v[200..].iter().all(|u| warm.contains(u)));
        assert!(
            warm.len() > 100 && warm.len() < 200,
            "{} distinct",
            warm.len()
        );
        assert_eq!(v, plan_viewers(1_000, 200, 500, 3));
        assert_ne!(v, plan_viewers(1_000, 200, 500, 4));
    }

    #[test]
    fn without_a_warm_up_every_user_may_be_asked_for() {
        let v = plan_viewers(50, 0, 400, 1);
        assert_eq!(v.len(), 400);
        assert!(v.iter().collect::<HashSet<_>>().len() > 40);
    }

    #[test]
    fn users_are_spread_before_any_is_repeated() {
        let v = spread_users(10, 25, 1);
        assert_eq!(v.len(), 25);
        assert_eq!(v[..10].iter().collect::<HashSet<_>>().len(), 10);
        assert_eq!(v[10..20].iter().collect::<HashSet<_>>().len(), 10);
        assert_eq!(v[20..].iter().collect::<HashSet<_>>().len(), 5);
    }

    #[test]
    fn only_the_expected_answer_of_each_scenario_is_a_success() {
        let every = [
            100u16, 200, 201, 202, 204, 206, 301, 302, 304, 400, 401, 403, 404, 409, 429, 500, 502,
            503, 504,
        ];
        let only = |accepts: fn(u16) -> bool, want: &[u16]| {
            let got: Vec<u16> = every.iter().copied().filter(|s| accepts(*s)).collect();
            assert_eq!(got, want);
        };
        only(feed_accepts, &[200]);
        only(like_accepts, &[204]);
        only(publish_accepts, &[201]);
        // A 500 and a 503 are never a successful sign in, whatever else is allowed.
        only(login_accepts, &[200, 401, 429]);
    }

    fn finished(
        rate_per_s: u64,
        connections: usize,
        took_ms: u64,
        fails: fn(u64) -> bool,
    ) -> (PathBuf, Verdict) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "sn-bench-finish-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let env = Env {
            common: Common {
                results_dir: root.display().to_string(),
                id: Some("t".to_owned()),
                data_dir: String::new(),
                origin: None,
                connections,
                timeout: Duration::from_secs(3600),
                seed: 0,
            },
            argv: vec!["sn-bench".to_owned()],
        };
        let plan = Plan {
            rate: rate_per_s,
            warmup: Duration::ZERO,
            duration: Duration::from_secs(1),
            connections,
            timeout: Duration::from_secs(3600),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let out = runtime.block_on(openloop::run(&plan, move |i| async move {
            tokio::time::sleep(Duration::from_millis(took_ms)).await;
            if fails(i) {
                Err(format!("status 503 for request {i}"))
            } else {
                Ok(None)
            }
        }));
        let verdict = runtime
            .block_on(finish(
                &env,
                "t",
                "T scenario",
                &plan,
                out,
                json!({}),
                json!({}),
                &format!("asked for {rate_per_s} requests a second for 1 s"),
                None,
            ))
            .unwrap();
        let folder = std::fs::read_dir(&root)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        (folder, verdict)
    }

    #[test]
    fn a_run_that_kept_its_schedule_says_what_it_achieved_and_exits_clean() {
        let (dir, verdict) = finished(100, 64, 2, |_| false);
        assert_eq!(verdict, Verdict::Clean);
        let result: Value =
            serde_json::from_slice(&std::fs::read(dir.join("result.json")).unwrap()).unwrap();
        assert_eq!(result["rate_per_s"], 100);
        assert_eq!(result["behind_schedule"], false);
        let sent = result["achieved_send_rate_per_s"].as_f64().unwrap();
        let done = result["achieved_completion_rate_per_s"].as_f64().unwrap();
        assert!((99.0..=101.0).contains(&sent) && (99.0..=101.0).contains(&done));
        assert!(result["elapsed_s"].as_f64().unwrap() < 1.1);
        let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
        assert!(!readme.contains("NOT KEPT"), "{readme}");
        assert!(readme.contains("sent 100.0 a second"), "{readme}");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_run_behind_schedule_never_states_the_asked_rate_as_achieved() {
        // 100 a second asked of a server that does 10 a second through one connection.
        let (dir, verdict) = finished(100, 1, 100, |_| false);
        assert_eq!(verdict, Verdict::Behind);
        let result: Value =
            serde_json::from_slice(&std::fs::read(dir.join("result.json")).unwrap()).unwrap();
        assert_eq!(result["rate_per_s"], 100);
        assert_eq!(result["behind_schedule"], true);
        assert!(result["behind_schedule_reason"].is_string());
        let sent = result["achieved_send_rate_per_s"].as_f64().unwrap();
        let done = result["achieved_completion_rate_per_s"].as_f64().unwrap();
        assert!(sent < 11.0 && done < 11.0, "sent {sent}, done {done}");
        assert!(result["elapsed_s"].as_f64().unwrap() > 9.5);
        let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
        assert!(readme.contains("THE SCHEDULE WAS NOT KEPT"), "{readme}");
        assert!(readme.contains("sent 10.1 a second"), "{readme}");
        // Every time the README names the rate it is as the rate asked for, and nowhere else.
        let named = readme.matches("100 requests a second").count();
        let asked = readme.matches("asked for 100 requests a second").count();
        assert!(named > 0 && named == asked, "{readme}");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn the_readme_counts_the_errors_and_says_the_percentiles_leave_them_out() {
        let (dir, verdict) = finished(10, 8, 20, |i| i % 5 == 0);
        assert_eq!(verdict, Verdict::Errors);
        let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
        assert!(
            readme.contains("Requests: 10, errors: 2, error share: 20.00%"),
            "{readme}"
        );
        assert!(
            readme.contains("the percentiles are over the 8 successful requests only"),
            "{readme}"
        );
        assert!(readme.contains("histogram-failed.hlog"), "{readme}");
        let result: Value =
            serde_json::from_slice(&std::fs::read(dir.join("result.json")).unwrap()).unwrap();
        assert_eq!(result["latency"]["count"], 8);
        assert_eq!(result["failed_latency"]["count"], 2);
        assert_eq!(
            (result["ok"].as_u64(), result["errors"].as_u64()),
            (Some(8), Some(2))
        );
        for name in ["histogram.hlog", "histogram-failed.hlog"] {
            assert!(dir.join(name).is_file(), "{name} is missing");
        }
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_run_with_no_success_states_the_failure_and_no_percentile() {
        let (dir, verdict) = finished(10, 8, 20, |_| true);
        assert_eq!(verdict, Verdict::Errors);
        let readme = std::fs::read_to_string(dir.join("README.md")).unwrap();
        assert!(
            readme.contains("no request succeeded, so there are no latency percentiles; 10 of 10 requests failed (100.0%)"),
            "{readme}"
        );
        for percentile in ["p50", "p90", "p99", " max "] {
            assert!(!readme.contains(percentile), "{percentile} in {readme}");
        }
        let result: Value =
            serde_json::from_slice(&std::fs::read(dir.join("result.json")).unwrap()).unwrap();
        assert!(result.get("latency").is_none(), "{result}");
        assert_eq!(result["failed_latency"]["count"], 10);
        assert!(!dir.join("histogram.hlog").exists());
        assert!(dir.join("histogram-failed.hlog").is_file());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn the_exit_codes_tell_the_outcomes_apart() {
        let codes = [
            Verdict::Clean.exit_code(),
            Verdict::Errors.exit_code(),
            Verdict::Behind.exit_code(),
        ];
        assert_eq!(codes, [0, 2, 3]);
        // 1 is the failure that stops a run before it has a result, 64 a bad command line.
        assert!(!codes.contains(&1) && !codes.contains(&64));
    }

    #[test]
    fn the_origin_flag_wins() {
        let common = Common {
            results_dir: String::new(),
            id: None,
            data_dir: String::new(),
            origin: Some("https://example.test".to_owned()),
            connections: 1,
            timeout: Duration::from_secs(30),
            seed: 0,
        };
        assert_eq!(origin_of(&common), "https://example.test");
    }
}
