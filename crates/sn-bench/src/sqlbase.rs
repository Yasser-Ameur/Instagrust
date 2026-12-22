//! P4's baseline, `sn-bench sql like-direct`: the like written as plain SQL against the
//! database, no HTTP and no server, so the cost of the application layer is the difference.
//!
//! Each request inserts the like with `ON CONFLICT DO NOTHING` and, when a row went in,
//! updates `post_counters`, in one transaction, driven by the same open loop as the HTTP run.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use sqlx::postgres::PgPoolOptions;

use crate::load::{Env, finish, load_dataset, spread_users};
use crate::openloop::{self, Plan, count_for};
use crate::rng::Rng;

pub async fn like_direct(
    env: &Env,
    db: Option<&str>,
    rate: u64,
    duration: Duration,
    name: &str,
) -> Result<crate::load::Verdict, String> {
    let db = db
        .map(str::to_owned)
        .or_else(|| std::env::var("SN_BENCH_DB").ok())
        .ok_or("sql like-direct needs --db (or SN_BENCH_DB)")?;
    let set = load_dataset(env, name)?;
    let posts = set.manifest.total_posts();
    if posts == 0 {
        return Err("the dataset has no posts to like".to_owned());
    }
    let pool = PgPoolOptions::new()
        .max_connections(u32::try_from(env.common.connections.min(64)).unwrap_or(64))
        .connect(&db)
        .await
        .map_err(|e| format!("connecting to the database: {e}"))?;
    let plan = Plan {
        rate,
        warmup: Duration::ZERO,
        duration,
        connections: env.common.connections.min(64),
        timeout: env.common.timeout,
    };
    let total = count_for(rate, duration);
    let users = spread_users(set.tokens.len(), total, env.common.seed);
    let root = Rng::new(env.common.seed);
    let pairs: Vec<(i64, i64)> = (0..total)
        .map(|i| {
            let post = set.manifest.post_id(root.fork(21, i).below(posts))?;
            let user = users
                .get(usize::try_from(i).unwrap_or(0))
                .and_then(|u| set.tokens.get(*u))
                .map_or(0, |t| t.user_id);
            Ok((post, user))
        })
        .collect::<Result<_, String>>()?;
    let pairs = Arc::new(pairs);
    let p = pool.clone();
    let out = openloop::run(&plan, move |i| {
        let (pool, pairs) = (p.clone(), pairs.clone());
        async move {
            let (post, user) = *pairs
                .get(usize::try_from(i).unwrap_or(usize::MAX))
                .ok_or("no pair for this request")?;
            let e = |what: &str| {
                let what = what.to_owned();
                move |err: sqlx::Error| format!("{what}: {err}")
            };
            let mut tx = pool.begin().await.map_err(e("begin"))?;
            let inserted = sqlx::query(
                "INSERT INTO likes (post_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
            )
            .bind(post)
            .bind(user)
            .execute(&mut *tx)
            .await
            .map_err(e("insert"))?
            .rows_affected();
            if inserted == 1 {
                sqlx::query(
                    "UPDATE post_counters SET like_count = like_count + 1 WHERE post_id = $1",
                )
                .bind(post)
                .execute(&mut *tx)
                .await
                .map_err(e("update"))?;
            }
            tx.commit().await.map_err(e("commit"))?;
            Ok(None)
        }
    })
    .await;
    pool.close().await;
    let conditions = format!(
        "asked for {rate} direct SQL likes a second for {} s, one transaction each (INSERT ON CONFLICT DO NOTHING, then UPDATE post_counters), dataset {name}",
        duration.as_secs()
    );
    let extra = json!({"scenario": "sql-like-direct", "baseline_of": "P4"});
    let dataset = json!({"name": name, "seed": set.manifest.seed, "users": set.manifest.users, "posts": posts});
    finish(
        env,
        "p4-like-direct",
        "P4 baseline, like by direct SQL",
        &plan,
        out,
        dataset,
        extra,
        &conditions,
        Some(&db),
    )
    .await
}
