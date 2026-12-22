//! B-P1b, the Lemmy baseline (PERFORMANCE P1).
//!
//! `baseline lemmy --run` drives the post list a Lemmy 0.19.21 serves to a subscriber, at the
//! rate and for the time given, with the same open loop as P1. It needs a Lemmy you
//! installed, loaded with D1, and one login token per viewer in the file named by `--tokens`
//! (one JWT a line).
//!
//! `baseline lemmy --load D1` would write D1 into Lemmy's schema. That needs the 0.19.21
//! schema, which cannot be checked here without installing Lemmy (this project does not
//! download it), so the command stops with the reason instead of writing rows from memory of
//! a schema. PERFORMANCE says what follows: the revision reports why, and the launch gate is
//! decided by a new ADR, not by silence.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::http::{Call, Client};
use crate::load::{Env, finish, origin_of};
use crate::openloop::{self, Plan};

pub const LIST_PATH: &str = "/api/v3/post/list?type_=Subscribed&sort=New&limit=20";

pub fn load(name: &str) -> Result<bool, String> {
    Err(format!(
        "baseline lemmy --load {name}: not implemented. Loading D1 needs Lemmy 0.19.21's database schema \
         (person, community, community_follower, post and the aggregates), which this build cannot read \
         without a Lemmy to read it from. Install Lemmy 0.19.21 yourself and load it; README.md of this \
         crate and DECISIONS Revision 62 say how the run side is driven. Until then B-P1b has no number."
    ))
}

pub async fn run(
    env: &Env,
    addr: &str,
    rate: u64,
    duration: Duration,
    warmup: Duration,
    tokens: Option<&str>,
) -> Result<crate::load::Verdict, String> {
    let file = tokens.ok_or("baseline lemmy --run needs --tokens <file>: one Lemmy login token (JWT) a line, one per viewer")?;
    let jwts: Vec<String> = std::fs::read_to_string(file)
        .map_err(|e| format!("reading {file}: {e}"))?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    if jwts.is_empty() {
        return Err(format!("{file} holds no tokens"));
    }
    let client =
        Arc::new(Client::new(addr, &origin_of(&env.common)).with_timeout(env.common.timeout));
    let plan = Plan {
        rate,
        warmup,
        duration,
        connections: env.common.connections,
        timeout: env.common.timeout,
    };
    let jwts = Arc::new(jwts);
    let out = openloop::run(&plan, move |i| {
        let (client, jwts) = (client.clone(), jwts.clone());
        async move {
            let jwt = jwts
                .get(usize::try_from(i).unwrap_or(0) % jwts.len())
                .ok_or("no token")?;
            let call = Call {
                headers: vec![("authorization", format!("Bearer {jwt}"))],
                ..Call::default()
            };
            let reply = client.request(hyper::Method::GET, LIST_PATH, call).await?;
            if reply.status == 200 {
                Ok(None)
            } else {
                Err(format!("lemmy post list: status {}", reply.status))
            }
        }
    })
    .await;
    let conditions = format!(
        "asked for {rate} requests a second for {} s after {} s of warm-up at {addr}, GET {LIST_PATH}; Lemmy computes vote and comment aggregates per post and uses its own cache, and ran without Caddy",
        duration.as_secs(),
        warmup.as_secs()
    );
    let extra =
        json!({"scenario": "baseline-lemmy", "addr": addr, "path": LIST_PATH, "viewers": file});
    finish(
        env,
        "bp1b-lemmy",
        "B-P1b Lemmy subscribed post list",
        &plan,
        out,
        json!({"loaded_by": "the owner, see Revision 62"}),
        extra,
        &conditions,
        None,
    )
    .await
}
