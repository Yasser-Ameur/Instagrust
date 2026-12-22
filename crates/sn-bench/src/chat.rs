//! P5, chat send to deliver, and P6, the memory of idle WebSockets.
//!
//! P5 needs conversations the server accepts messages for. They are written straight into the
//! database before the run: for each conversation two seeded users, each with an identity,
//! one device certified by that identity, a direct conversation holding both devices, and a
//! real MLS group made natively by `sn-mls` on the sending device. The messages sent are real
//! MLS application messages of that group, generated before the run, so the server parses real
//! headers (DESIGN 4.5.1). The receiving device does not decrypt them: it never joined the
//! group, and the server neither knows nor checks that.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hyper::Method;
use serde_json::json;
use sqlx::{Connection, PgConnection};
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;

use crate::dataset::Loaded;
use crate::http::Client;
use crate::load::{Env, finish, load_dataset, origin_of};
use crate::openloop::{self, Plan, count_for, new_histogram};
use crate::results::{self, Report};
use crate::seed::id_at;
use crate::sysproc;
use crate::ws::{self, Frame};

const DEVICE_BASE: i64 = 4_000_000_000;
const CONVERSATION_BASE: i64 = 4_500_000_000;
/// How long after the answer a message may take to reach the other device before it counts as lost.
const LOST_AFTER: Duration = Duration::from_secs(10);
/// Sockets opened at once.
const OPENING: usize = 200;

pub struct Conversation {
    pub id: i64,
    pub sender_user: i64,
    pub receiver_user: i64,
    pub sender_device: i64,
    pub receiver_device: i64,
    pub sender_token: String,
    pub receiver_token: String,
    pub group_id: Vec<u8>,
    /// Base64 MLS messages, in the order they were made.
    pub messages: Vec<String>,
}

fn mls(e: sn_mls::MlsError) -> String {
    format!("sn-mls: {e}")
}

fn json_field(text: &str, key: &str) -> Result<String, String> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get(key).and_then(|f| f.as_str()).map(str::to_owned))
        .ok_or_else(|| format!("sn-mls answered without {key}"))
}

pub fn direct_key(a: i64, b: i64) -> Vec<u8> {
    let (low, high) = (a.min(b), a.max(b));
    [low.to_be_bytes(), high.to_be_bytes()].concat()
}

/// Everything the database rows of the conversations hold.
#[derive(Default)]
struct Rows {
    identity_users: Vec<i64>,
    identity_keys: Vec<Vec<u8>>,
    device_ids: Vec<i64>,
    device_users: Vec<i64>,
    device_keys: Vec<Vec<u8>>,
    device_certs: Vec<Vec<u8>>,
    conversation_ids: Vec<i64>,
    group_ids: Vec<Vec<u8>>,
    direct_keys: Vec<Vec<u8>>,
    creators: Vec<i64>,
}

/// Makes the identities, devices, MLS groups and messages. CPU work, so it runs off the
/// reactor.
fn make(
    set: &Loaded,
    conversations: usize,
    per_conversation: usize,
    now_ms: i64,
) -> Result<(Vec<Conversation>, Rows), String> {
    let mut out = Vec::with_capacity(conversations);
    let mut rows = Rows::default();
    for k in 0..conversations {
        let (a, b) = (
            set.tokens
                .get(2 * k)
                .ok_or("the dataset has too few users")?,
            set.tokens
                .get(2 * k + 1)
                .ok_or("the dataset has too few users")?,
        );
        let sender_device = id_at(DEVICE_BASE + i64::try_from(a.index).map_err(|e| e.to_string())?);
        let receiver_device =
            id_at(DEVICE_BASE + i64::try_from(b.index).map_err(|e| e.to_string())?);
        let mut keypairs = Vec::new();
        for (user, device) in [(a, sender_device), (b, receiver_device)] {
            let identity = sn_mls::generate_identity().map_err(mls)?;
            let seed = STANDARD
                .decode(json_field(&identity, "seed")?)
                .map_err(|e| e.to_string())?;
            let public = STANDARD
                .decode(json_field(&identity, "public")?)
                .map_err(|e| e.to_string())?;
            let keypair = sn_mls::generate_signature_keypair().map_err(mls)?;
            let signature_key = sn_mls::signature_public_key(&keypair).map_err(mls)?;
            let issued = now_ms - 60_000;
            let certificate = sn_mls::sign_device_certificate(
                &seed,
                &user.user_id.to_string(),
                &device.to_string(),
                &signature_key,
                issued,
                issued + 13 * 86_400_000,
            )
            .map_err(mls)?;
            rows.identity_users.push(user.user_id);
            rows.identity_keys.push(public);
            rows.device_ids.push(device);
            rows.device_users.push(user.user_id);
            rows.device_keys.push(signature_key);
            rows.device_certs.push(certificate);
            keypairs.push(keypair);
        }
        let mut client = sn_mls::MlsClient::create(
            keypairs.first().ok_or("no key pair")?,
            &a.user_id.to_string(),
            &sender_device.to_string(),
        )
        .map_err(mls)?;
        let group = client.create_group().map_err(mls)?;
        let mut messages = Vec::with_capacity(per_conversation);
        for m in 0..per_conversation {
            let sealed = client
                .encrypt(&group, format!("sn-bench message {k}.{m}").as_bytes())
                .map_err(mls)?;
            messages.push(json_field(&sealed, "mls_message")?);
        }
        let group_id = STANDARD.decode(&group).map_err(|e| e.to_string())?;
        let id = id_at(CONVERSATION_BASE + i64::try_from(k).map_err(|e| e.to_string())?);
        rows.conversation_ids.push(id);
        rows.group_ids.push(group_id.clone());
        rows.direct_keys.push(direct_key(a.user_id, b.user_id));
        rows.creators.push(a.user_id);
        out.push(Conversation {
            id,
            sender_user: a.user_id,
            receiver_user: b.user_id,
            sender_device,
            receiver_device,
            sender_token: a.token.clone(),
            receiver_token: b.token.clone(),
            group_id,
            messages,
        });
    }
    Ok((out, rows))
}

/// Writes the rows, replacing those of an earlier run of the same dataset.
async fn store(db: &str, rows: &Rows, now_ms: i64, convs: &[Conversation]) -> Result<(), String> {
    let e = |what: &str| {
        let what = what.to_owned();
        move |err: sqlx::Error| format!("{what}: {err}")
    };
    let mut conn = PgConnection::connect(db).await.map_err(e("connecting"))?;
    let mut tx = conn.begin().await.map_err(e("beginning"))?;
    sqlx::query("DELETE FROM chat_messages WHERE conversation_id = ANY($1)")
        .bind(&rows.conversation_ids)
        .execute(&mut *tx)
        .await
        .map_err(e("clearing messages"))?;
    sqlx::query("DELETE FROM conversation_devices WHERE conversation_id = ANY($1)")
        .bind(&rows.conversation_ids)
        .execute(&mut *tx)
        .await
        .map_err(e("clearing devices"))?;
    sqlx::query(
        "INSERT INTO identities (user_id, identity_key, seq, escrow, escrow_salt) \
         SELECT u, k, 1, '\\x00'::bytea, '\\x00000000000000000000000000000000'::bytea FROM UNNEST($1::bigint[], $2::bytea[]) AS t(u, k) \
         ON CONFLICT (user_id) DO UPDATE SET identity_key = EXCLUDED.identity_key, seq = 1, rotation_due = false",
    )
    .bind(&rows.identity_users)
    .bind(&rows.identity_keys)
    .execute(&mut *tx)
    .await
    .map_err(e("writing identities"))?;
    sqlx::query(
        "INSERT INTO devices (id, user_id, name, signature_key, certificate, identity_seq, issued_at_ms, expires_at_ms, certified_at) \
         SELECT i, u, 'sn-bench', k, c, 1, $5, $6, now() FROM UNNEST($1::bigint[], $2::bigint[], $3::bytea[], $4::bytea[]) AS t(i, u, k, c) \
         ON CONFLICT (id) DO UPDATE SET signature_key = EXCLUDED.signature_key, certificate = EXCLUDED.certificate, identity_seq = 1, \
             issued_at_ms = EXCLUDED.issued_at_ms, expires_at_ms = EXCLUDED.expires_at_ms, certified_at = now(), revoked_at = NULL",
    )
    .bind(&rows.device_ids)
    .bind(&rows.device_users)
    .bind(&rows.device_keys)
    .bind(&rows.device_certs)
    .bind(now_ms - 60_000)
    .bind(now_ms - 60_000 + 13 * 86_400_000)
    .execute(&mut *tx)
    .await
    .map_err(e("writing devices"))?;
    sqlx::query(
        "INSERT INTO conversations (id, group_id, is_direct, direct_key, created_by, epoch, next_seq) \
         SELECT i, g, true, d, u, 0, 1 FROM UNNEST($1::bigint[], $2::bytea[], $3::bytea[], $4::bigint[]) AS t(i, g, d, u) \
         ON CONFLICT (id) DO UPDATE SET group_id = EXCLUDED.group_id, epoch = 0, next_seq = 1",
    )
    .bind(&rows.conversation_ids)
    .bind(&rows.group_ids)
    .bind(&rows.direct_keys)
    .bind(&rows.creators)
    .execute(&mut *tx)
    .await
    .map_err(e("writing conversations"))?;
    let (mut c, mut u, mut d) = (Vec::new(), Vec::new(), Vec::new());
    for conv in convs {
        c.extend([conv.id, conv.id]);
        u.extend([conv.sender_user, conv.receiver_user]);
        d.extend([conv.sender_device, conv.receiver_device]);
    }
    sqlx::query(
        "INSERT INTO conversation_members (conversation_id, user_id, state) \
         SELECT c, u, 1 FROM UNNEST($1::bigint[], $2::bigint[]) AS t(c, u) \
         ON CONFLICT (conversation_id, user_id) DO UPDATE SET state = 1",
    )
    .bind(&c)
    .bind(&u)
    .execute(&mut *tx)
    .await
    .map_err(e("writing members"))?;
    sqlx::query(
        "INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
         SELECT c, d, 1 FROM UNNEST($1::bigint[], $2::bigint[]) AS t(c, d)",
    )
    .bind(&c)
    .bind(&d)
    .execute(&mut *tx)
    .await
    .map_err(e("writing conversation devices"))?;
    tx.commit().await.map_err(e("committing"))?;
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

fn client_msg_id(i: u64) -> String {
    format!("{i:032x}")
}

type Arrivals = Arc<Mutex<HashMap<(i64, i64), Instant>>>;

/// P5: `POST /conversations/{id}/messages`, timed to the `msg` frame at the other device.
#[allow(clippy::too_many_arguments, reason = "the flags of the command")]
pub async fn chat(
    env: &Env,
    addr: &str,
    connections: u64,
    conversations: u64,
    rate: u64,
    duration: Duration,
    db: Option<&str>,
    name: &str,
) -> Result<crate::load::Verdict, String> {
    let db = db
        .map(str::to_owned)
        .or_else(|| std::env::var("SN_BENCH_DB").ok())
        .ok_or("load chat writes its conversations first: pass --db (or set SN_BENCH_DB)")?;
    let set = load_dataset(env, name)?;
    let wanted = usize::try_from(conversations).map_err(|e| e.to_string())?;
    let sockets = usize::try_from(connections).map_err(|e| e.to_string())?;
    // Two devices a conversation: with fewer connections than that, fewer conversations are live.
    let active = wanted.min(sockets / 2).min(set.tokens.len() / 2);
    if active == 0 {
        return Err(
            "no conversation fits: it needs two connections and two dataset users".to_owned(),
        );
    }
    let total = count_for(rate, duration);
    let per = usize::try_from(total.div_ceil(active as u64))
        .map_err(|e| e.to_string())?
        .max(1);
    println!("preparing {active} conversations with {per} MLS messages each");
    let started = std::time::Instant::now();
    let now = now_ms();
    let prepared = {
        let set = Arc::new(set);
        let s = set.clone();
        let (convs, rows) = tokio::task::spawn_blocking(move || make(&s, active, per, now))
            .await
            .map_err(|e| e.to_string())??;
        store(&db, &rows, now, &convs).await?;
        (
            Arc::try_unwrap(set).map_err(|_| "dataset still shared".to_owned())?,
            convs,
        )
    };
    let (set, convs) = prepared;
    println!("prepared in {:.1} s", started.elapsed().as_secs_f64());
    let convs = Arc::new(convs);
    let origin = origin_of(&env.common);

    // Sockets: the receiving device of every conversation, then the sending one.
    let (stop_tx, stop_rx) = watch::channel(false);
    let timeout = env.common.timeout;
    let arrivals: Arrivals = Arrivals::default();
    let mut tasks = tokio::task::JoinSet::new();
    let gate = Arc::new(Semaphore::new(OPENING));
    // Sockets open, the first errors, and how many failed.
    let opened = Arc::new(Mutex::new((0u64, Vec::<String>::new(), 0u64)));
    for conv in convs.iter() {
        for (receiving, token, device) in [
            (true, conv.receiver_token.clone(), conv.receiver_device),
            (false, conv.sender_token.clone(), conv.sender_device),
        ] {
            let (gate, origin, addr, stop, arrivals, opened) = (
                gate.clone(),
                origin.clone(),
                addr.to_owned(),
                stop_rx.clone(),
                arrivals.clone(),
                opened.clone(),
            );
            tasks.spawn(async move {
                let place = gate.acquire_owned().await;
                let socket =
                    ws::connect(&addr, &origin, &token, Some(&device.to_string()), timeout).await;
                drop(place);
                match socket {
                    Ok(socket) => {
                        opened.lock().unwrap_or_else(|e| e.into_inner()).0 += 1;
                        let record = move |frame: Frame| {
                            if receiving && let Frame::Msg { conversation, seq } = frame {
                                arrivals
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert((conversation, seq), Instant::now());
                            }
                        };
                        let _ = ws::hold(socket, stop, record).await;
                    }
                    Err(e) => {
                        let mut state = opened.lock().unwrap_or_else(|e| e.into_inner());
                        if state.1.len() < 5 {
                            state.1.push(e);
                        }
                        state.2 += 1;
                    }
                }
            });
        }
    }
    let want = convs.len() as u64 * 2;
    loop {
        let (open, failed) = {
            let state = opened.lock().unwrap_or_else(|e| e.into_inner());
            (state.0, state.2)
        };
        if open + failed >= want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (open, open_errors) = {
        let state = opened.lock().unwrap_or_else(|e| e.into_inner());
        (state.0, state.1.clone())
    };
    println!("{open} of {want} sockets open");
    if open < want {
        let _ = stop_tx.send(true);
        while tasks.join_next().await.is_some() {}
        return Err(format!(
            "only {open} of {want} sockets opened; first errors: {open_errors:?}"
        ));
    }

    let client = Arc::new(Client::new(addr, &origin).with_timeout(env.common.timeout));
    let plan = Plan {
        rate,
        warmup: Duration::ZERO,
        duration,
        connections: env.common.connections,
        timeout: env.common.timeout,
    };
    let (c2, a2) = (convs.clone(), arrivals.clone());
    let out = openloop::run(&plan, move |i| {
        let (client, convs, arrivals) = (client.clone(), c2.clone(), a2.clone());
        async move {
            let n = convs.len() as u64;
            let conv = convs.get(usize::try_from(i % n).unwrap_or(0)).ok_or("no conversation")?;
            let message = conv.messages.get(usize::try_from(i / n).unwrap_or(0)).ok_or("no message left for this conversation")?;
            let body = json!({"device_id": conv.sender_device.to_string(), "client_msg_id": client_msg_id(i), "mls_message": message}).to_string();
            let path = format!("/api/v1/conversations/{}/messages", conv.id);
            let reply = client.send_json(Method::POST, &path, Some(&conv.sender_token), body).await?;
            if reply.status != 201 {
                return Err(format!("send: status {} {}", reply.status, String::from_utf8_lossy(&reply.body).chars().take(120).collect::<String>()));
            }
            let seq = serde_json::from_slice::<serde_json::Value>(&reply.body).ok().and_then(|v| v.get("seq").and_then(serde_json::Value::as_i64)).ok_or("the answer has no seq")?;
            let deadline = Instant::now() + LOST_AFTER;
            loop {
                if let Some(at) = arrivals.lock().unwrap_or_else(|e| e.into_inner()).remove(&(conv.id, seq)) {
                    return Ok(Some(at));
                }
                if Instant::now() >= deadline {
                    return Err(format!("lost: conversation {} seq {seq} did not reach the other device within 10 s", conv.id));
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    })
    .await;
    let _ = stop_tx.send(true);
    while tasks.join_next().await.is_some() {}
    let conditions = format!(
        "asked for {rate} messages a second for {} s over {} two device conversations and {open} authenticated WebSockets at {addr}, from the POST's scheduled time to the msg frame at the other device; lost messages are the errors",
        duration.as_secs(),
        convs.len()
    );
    let extra = json!({"scenario": "chat", "addr": addr, "conversations": convs.len(), "websockets": open, "messages_per_conversation": per, "receiver_decrypts": false});
    let dataset = json!({"name": name, "seed": set.manifest.seed, "users": set.manifest.users});
    finish(
        env,
        "p5-chat",
        "P5 chat send to deliver",
        &plan,
        out,
        dataset,
        extra,
        &conditions,
        Some(&db),
    )
    .await
}

/// P6: opens `connections` authenticated sockets, holds them for `hold`, and reports the
/// resident memory of `snd` per socket from `/proc/<pid>/status`.
pub async fn idle(
    env: &Env,
    addr: &str,
    connections: u64,
    hold: Duration,
    pid: Option<u32>,
    db: Option<&str>,
    name: &str,
) -> Result<bool, String> {
    let set = load_dataset(env, name)?;
    let want = usize::try_from(connections).map_err(|e| e.to_string())?;
    if want > set.tokens.len() {
        return Err(format!(
            "{want} connections need {want} users with a session each; the dataset has {}",
            set.tokens.len()
        ));
    }
    let pid = pid.or_else(sysproc::find_snd);
    let before = pid.and_then(sysproc::rss_kib);
    let origin = origin_of(&env.common);
    let (stop_tx, stop_rx) = watch::channel(false);
    let timeout = env.common.timeout;
    let gate = Arc::new(Semaphore::new(OPENING));
    let connect_times = Arc::new(Mutex::new(new_histogram()));
    let state = Arc::new(Mutex::new((0u64, 0u64, Vec::<String>::new(), 0u64)));
    let mut tasks = tokio::task::JoinSet::new();
    for t in set.tokens.iter().take(want) {
        let (gate, origin, addr, token, stop, times, state) = (
            gate.clone(),
            origin.clone(),
            addr.to_owned(),
            t.token.clone(),
            stop_rx.clone(),
            connect_times.clone(),
            state.clone(),
        );
        tasks.spawn(async move {
            let place = gate.acquire_owned().await;
            let began = std::time::Instant::now();
            let socket = ws::connect(&addr, &origin, &token, None, timeout).await;
            drop(place);
            match socket {
                Ok(socket) => {
                    let us = u64::try_from(began.elapsed().as_micros())
                        .unwrap_or(u64::MAX)
                        .max(1);
                    times
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .saturating_record(us);
                    state.lock().unwrap_or_else(|e| e.into_inner()).0 += 1;
                    if hold_until(socket, stop).await {
                        state.lock().unwrap_or_else(|e| e.into_inner()).3 += 1;
                    }
                }
                Err(e) => {
                    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                    s.1 += 1;
                    if s.2.len() < 5 {
                        s.2.push(e);
                    }
                }
            }
        });
    }
    loop {
        let (open, failed) = {
            let s = state.lock().unwrap_or_else(|e| e.into_inner());
            (s.0, s.1)
        };
        if open + failed >= connections {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let held_from = std::time::Instant::now();
    tokio::time::sleep(hold).await;
    let after = pid.and_then(sysproc::rss_kib);
    let (open, failed, errors, dropped) = {
        let s = state.lock().unwrap_or_else(|e| e.into_inner());
        (s.0, s.1, s.2.clone(), s.3)
    };
    let _ = stop_tx.send(true);
    while tasks.join_next().await.is_some() {}
    let per_socket_bytes = before
        .zip(after)
        .filter(|_| open > 0)
        .map(|(b, a)| (a as f64 - b as f64) * 1024.0 / open as f64);
    let within = per_socket_bytes.is_some_and(|b| b <= 16.0 * 1024.0);
    let sentence = match per_socket_bytes {
        Some(b) => format!(
            "P6 idle WebSockets: {:.0} bytes of snd resident memory per authenticated connection over {open} connections held {} s at {addr}, {} the bound of 16 KiB.",
            b,
            hold.as_secs(),
            if within { "within" } else { "OVER" }
        ),
        None => format!(
            "P6 idle WebSockets: {open} authenticated connections held {} s at {addr}; the resident memory of snd was not read (no /proc, so this needs Linux and the pid of snd).",
            hold.as_secs()
        ),
    };
    let histogram = connect_times
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let report = Report {
        id: env
            .common
            .id
            .clone()
            .unwrap_or_else(|| "p6-idle-ws".to_owned()),
        argv: env.argv.clone(),
        sentence: sentence.clone(),
        body: json!({
            "scenario": "idle-ws", "addr": addr, "connections_asked": connections, "open": open, "failed": failed, "first_errors": errors,
            "closed_by_server_during_hold": dropped, "snd_pid": pid, "snd_rss_kib_before": before, "snd_rss_kib_after": after,
            "bytes_per_connection": per_socket_bytes, "within_bound": within, "hold_s": hold.as_secs(), "held_for_s": held_from.elapsed().as_secs_f64(),
            "histogram_is": "time from the start of the upgrade to the ready frame, per connection",
            "dataset": {"name": name, "seed": set.manifest.seed, "users": set.manifest.users},
        }),
        histogram: Some(histogram),
        failed_histogram: None,
        warmup: Duration::ZERO,
        duration: hold,
    };
    let postgres = results::postgres_version(db).await;
    let dir = results::write_today(
        Path::new(&env.common.results_dir),
        &report,
        &results::machine_text(&postgres, Some(Path::new("deploy/bench.toml"))),
    )?;
    println!("{sentence}\nresult: {}", dir.display());
    Ok(failed == 0 && dropped == 0 && (per_socket_bytes.is_none() || within))
}

/// Holds a socket until told to stop; true when the server ended it first.
async fn hold_until(socket: ws::Socket, stop: watch::Receiver<bool>) -> bool {
    ws::hold(socket, stop, |_| {}).await.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_key_is_the_smaller_user_id_then_the_larger() {
        let key = direct_key(9, 3);
        assert_eq!(key.len(), 16);
        assert_eq!(&key[..8], &3i64.to_be_bytes());
        assert_eq!(&key[8..], &9i64.to_be_bytes());
        assert_eq!(key, direct_key(3, 9));
    }

    #[test]
    fn a_client_message_id_is_32_hex_digits() {
        assert_eq!(client_msg_id(255), "000000000000000000000000000000ff");
    }

    #[test]
    fn a_made_message_has_the_header_the_server_reads() {
        // The header parser of sn-chat reads wire format 2 (a private message), the group id,
        // the epoch and the content type from the first bytes: check the first two bytes are
        // MLS 1.0 and the wire format of a PrivateMessage.
        let keypair = sn_mls::generate_signature_keypair().unwrap();
        let mut client = sn_mls::MlsClient::create(&keypair, "1", "2").unwrap();
        let group = client.create_group().unwrap();
        let sealed = client.encrypt(&group, b"hello").unwrap();
        let bytes = STANDARD
            .decode(json_field(&sealed, "mls_message").unwrap())
            .unwrap();
        assert_eq!(&bytes[..4], &[0, 1, 0, 2], "version 1.0, wire format 2");
        let gid = STANDARD.decode(&group).unwrap();
        assert!(
            bytes.windows(gid.len()).any(|w| w == gid.as_slice()),
            "the group id is in the header"
        );
    }
}
