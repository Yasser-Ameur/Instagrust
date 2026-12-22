#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration tests fail loudly"
)]

//! The key package tests of THREAT-MODEL section 9, with key packages made by
//! the native sn-mls client of each device.

mod common;

use std::collections::HashSet;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use serde_json::{Value, json};
use sn_core::{Id, RateAction};
use sn_graph::MessagePermission;

/// `count` one-time packages and the last-resort one, made by an sn-mls client for this device
/// key pair and credential: (one-time, last resort), base64.
fn make_packages(pair: &[u8], user: i64, device: i64, count: u32) -> (Vec<String>, String) {
    let mut client =
        sn_mls::MlsClient::create(pair, &user.to_string(), &device.to_string()).unwrap();
    let list: Vec<String> = serde_json::from_str(&client.new_key_packages(count).unwrap()).unwrap();
    let last: String =
        serde_json::from_str(&client.new_last_resort_key_package().unwrap()).unwrap();
    (list, last)
}

async fn upload(app: &App, who: &User, device: i64, body: Value) -> Resp {
    call(
        app,
        "POST",
        &format!("/devices/{device}/key-packages"),
        Some(body),
        who,
    )
    .await
}

/// `POST /devices/{device}/key-packages` from the device's bound session.
async fn upload_own(app: &App, user: &User, device: i64, body: Value) -> Resp {
    let session = session_for(app, user, device);
    upload(app, &session, device, body).await
}

async fn claim(app: &App, who: &User, target: i64) -> Resp {
    call(
        app,
        "POST",
        &format!("/users/{target}/key-packages/claim"),
        Some(json!({})),
        who,
    )
    .await
}

async fn stored(app: &App, device: i64) -> i64 {
    scalar(
        app,
        &format!("SELECT count(*) FROM key_packages WHERE device_id = {device}"),
    )
    .await
}

/// An active device of `user` holding `count` one-time packages and a last-resort one, uploaded
/// through the route: (device id, one-time packages, last resort).
async fn stocked_device(app: &App, user: &User, count: u32) -> (i64, Vec<String>, String) {
    let (id, pair, _) = active_device_keyed(app, user, "stocked").await;
    let (list, last) = make_packages(&pair, user.id, id, count);
    let r = upload_own(
        app,
        user,
        id,
        json!({ "key_packages": list, "last_resort": last }),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    (id, list, last)
}

/// A device still pending, with packages made for it, cannot store them, from its own session.
#[tokio::test]
async fn pending_device_cannot_upload_packages() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (pair, public) = device_key();
    let r = register(&app, &ana, "pending", &public).await;
    assert_eq!(r.status, 201, "{}", r.body);
    let device: i64 = r.body["id"].as_str().unwrap().parse().unwrap();
    let (list, last) = make_packages(&pair, ana.id, device, 3);
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": list, "last_resort": last }),
    )
    .await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(r.code(), "not_found", "the device API's answer");
    assert_eq!(stored(&app, device).await, 0);
}

/// A device whose certificate has expired, though correctly signed, stores nothing.
#[tokio::test]
async fn expired_certificate_cannot_upload_packages() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (device, pair, public) = active_device_keyed(&app, &ana, "old").await;
    let expires = now_ms() - 10_000;
    let issued = expires - 14 * DAY_MS;
    let cert = sign(&ana.seed, ana.id, device, &public, issued, expires);
    sqlx::query(
        "UPDATE devices SET certificate = $2, issued_at_ms = $3, expires_at_ms = $4 WHERE id = $1",
    )
    .bind(device)
    .bind(&cert)
    .bind(issued)
    .bind(expires)
    .execute(&app.db.owner)
    .await
    .unwrap();
    let (list, last) = make_packages(&pair, ana.id, device, 3);
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": list, "last_resort": last }),
    )
    .await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(r.code(), "not_found", "the device API's answer");
    assert_eq!(stored(&app, device).await, 0);
}

/// Another session of the same user, unbound or bound to another device, cannot upload for the
/// device; the bound one can, and the count reads back what it stored to any session of the owner only.
#[tokio::test]
async fn upload_only_from_the_bound_session() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (device, pair, _) = active_device_keyed(&app, &ana, "phone").await;
    let (list, last) = make_packages(&pair, ana.id, device, 5);
    let body = json!({ "key_packages": list, "last_resort": last });
    let other = second_session(&app, &ana).await;
    let r = upload(&app, &other, device, body.clone()).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // Nor the session bound to another active device of the same user.
    let (sibling, _, _) = active_device_keyed(&app, &ana, "tablet").await;
    let r = upload(
        &app,
        &session_for(&app, &ana, sibling),
        device,
        body.clone(),
    )
    .await;
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(stored(&app, device).await, 0);
    let r = upload_own(&app, &ana, device, body).await;
    assert_eq!(r.status, 204, "{}", r.body);
    let path = format!("/devices/{device}/key-packages/count");
    let r = call(&app, "GET", &path, None, &other).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body, json!({ "one_time": 5, "has_last_resort": true }));
    let r = call(&app, "GET", &path, None, &bob).await;
    assert_eq!(r.status, 404, "{}", r.body);
    // A new last-resort package replaces the stored one.
    let (_, newer) = make_packages(&pair, ana.id, device, 0);
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": [], "last_resort": newer }),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    let kept: Vec<u8> = sqlx::query_scalar(
        "SELECT key_package FROM key_packages WHERE device_id = $1 AND last_resort",
    )
    .bind(device)
    .fetch_one(&app.db.owner)
    .await
    .unwrap();
    assert_eq!(kept, STANDARD.decode(&newer).unwrap());
    assert_eq!(stored(&app, device).await, 6);
}

/// Overwrites the lifetime's end of an encoded package, found by its value.
fn with_not_after(package: &[u8], not_after: u64) -> Vec<u8> {
    let head = sn_devices::parse_key_package_head(package).unwrap();
    let mut needle = head.not_before.to_be_bytes().to_vec();
    needle.extend_from_slice(&head.not_after.to_be_bytes());
    let at = package
        .windows(16)
        .position(|w| w == needle.as_slice())
        .unwrap();
    let mut out = package.to_vec();
    out[at + 8..at + 16].copy_from_slice(&not_after.to_be_bytes());
    out
}

/// Another user, another device, another device's key, another cipher suite, an expired
/// lifetime, cut or random or oversized bytes, and a bad package among good ones: each answers
/// the same 422 and stores nothing (THREAT-MODEL T54).
#[tokio::test]
async fn key_package_credential_checked() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (device, pair, _) = active_device_keyed(&app, &ana, "a").await;
    let (other, other_pair, _) = active_device_keyed(&app, &ana, "b").await;
    let good = make_packages(&pair, ana.id, device, 1).0.remove(0);
    let good_bytes = STANDARD.decode(&good).unwrap();
    let mut suite = good_bytes.clone();
    suite[7] = 0x02; // the cipher suite follows the two versions and the wire format
    let now = u64::try_from(now_ms() / 1000).unwrap();
    let cases: Vec<(&str, String)> = vec![
        (
            "another user",
            make_packages(&pair, bob.id, device, 1).0.remove(0),
        ),
        (
            "another device",
            make_packages(&pair, ana.id, other, 1).0.remove(0),
        ),
        (
            "another device's key",
            make_packages(&other_pair, ana.id, device, 1).0.remove(0),
        ),
        ("another cipher suite", STANDARD.encode(&suite)),
        (
            "an expired lifetime",
            STANDARD.encode(with_not_after(&good_bytes, now - 60)),
        ),
        ("cut short", STANDARD.encode(&good_bytes[..40])),
        ("random bytes", STANDARD.encode([0x5au8; 300])),
        ("not base64", "%%%".to_owned()),
        ("over 4 KiB", STANDARD.encode(vec![0u8; 4097])),
    ];
    let mut bodies = HashSet::new();
    for (what, package) in &cases {
        for body in [
            json!({ "key_packages": [package], "last_resort": null }),
            json!({ "key_packages": [good, package], "last_resort": null }),
            json!({ "key_packages": [good], "last_resort": package }),
        ] {
            let r = upload_own(&app, &ana, device, body).await;
            assert_eq!(r.status, 422, "{what}: {}", r.body);
            bodies.insert(r.body.to_string());
        }
    }
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert_eq!(stored(&app, device).await, 0);
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": [good], "last_resort": null }),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
}

/// At most 100 packages an upload and 200 one-time packages a device; nothing at all is refused.
#[tokio::test]
async fn upload_caps() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (device, pair, _) = active_device_keyed(&app, &ana, "a").await;
    let (list, _) = make_packages(&pair, ana.id, device, 201);
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": list[..101], "last_resort": null }),
    )
    .await;
    assert_eq!(r.status, 422, "{}", r.body);
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": [], "last_resort": null }),
    )
    .await;
    assert_eq!(r.status, 422, "{}", r.body);
    for chunk in [&list[..100], &list[100..200]] {
        let r = upload_own(
            &app,
            &ana,
            device,
            json!({ "key_packages": chunk, "last_resort": null }),
        )
        .await;
        assert_eq!(r.status, 204, "{}", r.body);
    }
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": list[200..], "last_resort": null }),
    )
    .await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["limit"], "key_packages");
    assert_eq!(stored(&app, device).await, 200);
}

/// 50 concurrent claims of a device with 10 packages return each once, then the last-resort
/// one, which survives `devices.gc` and the claims (THREAT-MODEL T25).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn key_package_single_claim() {
    let _slot = db_slot_alone().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (device, list, last) = stocked_device(&app, &bob, 10).await;
    let mut tasks = Vec::new();
    for _ in 0..50 {
        let router = app.router.clone();
        let (sid, target) = (ana.sid.clone(), bob.id);
        tasks.push(tokio::spawn(async move {
            send(
                &router,
                request(
                    "POST",
                    &format!("/api/v1/users/{target}/key-packages/claim"),
                    Some(&json!({})),
                    Some(&sid),
                ),
            )
            .await
        }));
    }
    let mut one_time = Vec::new();
    let mut last_resort = 0;
    for task in tasks {
        let r = task.await.unwrap();
        assert_eq!(r.status, 200, "{}", r.body);
        let packages = r.body["packages"].as_array().unwrap();
        assert_eq!(packages.len(), 1, "{}", r.body);
        assert_eq!(packages[0]["device_id"], device.to_string());
        let package = packages[0]["key_package"].as_str().unwrap().to_owned();
        if package == last {
            last_resort += 1;
        } else {
            one_time.push(package);
        }
    }
    let distinct: HashSet<&String> = one_time.iter().collect();
    assert_eq!(one_time.len(), 10, "every one-time package once");
    assert_eq!(distinct.len(), 10);
    assert!(one_time.iter().all(|p| list.contains(p)));
    assert_eq!(last_resort, 40);
    run_gc(&app).await;
    let r = claim(&app, &ana, bob.id).await;
    assert_eq!(r.body["packages"][0]["key_package"], last);
    assert_eq!(stored(&app, device).await, 1);
}

/// `devices.gc` deletes one-time packages minted more than 60 days ago, keeps younger ones, and
/// never deletes the last-resort package of an active device, however old.
#[tokio::test]
async fn gc_keeps_last_resort() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (device, _, _) = active_device_keyed(&app, &ana, "a").await;
    let now = now_ms();
    let old = Id::min_at(now - 61 * DAY_MS).as_i64();
    let young = Id::min_at(now - 59 * DAY_MS).as_i64();
    for (id, last_resort) in [
        (old, true),
        (old + 1, false),
        (old + 2, false),
        (young, false),
    ] {
        sqlx::query(
            "INSERT INTO key_packages (id, device_id, key_package, last_resort, created_at) \
             VALUES ($1, $2, $3, $4, now() - interval '61 days')",
        )
        .bind(id)
        .bind(device)
        .bind(vec![1u8; 8])
        .bind(last_resort)
        .execute(&app.db.owner)
        .await
        .unwrap();
    }
    run_gc(&app).await;
    let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM key_packages ORDER BY id")
        .fetch_all(&app.db.owner)
        .await
        .unwrap();
    assert_eq!(left, vec![old, young]);
}

/// Inserts a package for a device directly, as a row written before the device changed state.
async fn insert_package(app: &App, device: i64, last_resort: bool) {
    let id = app.seeds.next_id().unwrap().as_i64();
    sqlx::query(
        "INSERT INTO key_packages (id, device_id, key_package, last_resort) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(device)
    .bind(device.to_be_bytes().to_vec())
    .bind(last_resort)
    .execute(&app.db.owner)
    .await
    .unwrap();
}

/// A claim serves only devices its directory lists: never a pending, revoked or
/// certificate-expired device, whatever packages they still hold.
#[tokio::test]
async fn claim_serves_only_active_devices() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (active, _, _) = stocked_device(&app, &bob, 2).await;
    let (_, public) = device_key();
    let pending: i64 = register(&app, &bob, "pending", &public).await.body["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let (expired, _) = active_device(&app, &bob, "expired").await;
    let (revoked, _) = active_device(&app, &bob, "revoked").await;
    for device in [pending, expired, revoked] {
        insert_package(&app, device, false).await;
        insert_package(&app, device, true).await;
    }
    exec(
        &app,
        &format!(
            "UPDATE devices SET expires_at_ms = {} WHERE id = {expired}",
            now_ms() - 1
        ),
    )
    .await;
    assert_eq!(revoke(&app, &bob, revoked).await.status, 204);
    let r = claim(&app, &ana, bob.id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let served: Vec<&str> = r.body["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["device_id"].as_str().unwrap())
        .collect();
    assert_eq!(served, vec![active.to_string()]);
    let listed: Vec<&str> = r.body["directory"]["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec![active.to_string()]);
    // `take_key_package` itself checks the device in the statement that takes: called straight,
    // as a pending add claim will call it, it serves nothing of these devices either.
    let mut conn = app.db.app.acquire().await.unwrap();
    for device in [pending, expired, revoked] {
        let taken = app
            .devices
            .take_key_package(&mut conn, Id::from_i64(device))
            .await
            .unwrap();
        assert_eq!(taken, None, "{device} served");
        assert_eq!(stored(&app, device).await, 2, "{device} kept its packages");
    }
}

/// A one-time package must outlive the 60 days `devices.gc` keeps it, by a day, so a stored
/// one-time package is deleted before its lifetime ends; a last-resort package need only be
/// unexpired.
#[tokio::test]
async fn one_time_packages_outlive_gc() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (device, pair, _) = active_device_keyed(&app, &ana, "a").await;
    let good = STANDARD
        .decode(make_packages(&pair, ana.id, device, 1).0.remove(0))
        .unwrap();
    let now = u64::try_from(now_ms() / 1000).unwrap();
    let day = 24 * 60 * 60;
    let short = STANDARD.encode(with_not_after(&good, now + 60 * day));
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": [short], "last_resort": null }),
    )
    .await;
    assert_eq!(r.status, 422, "{}", r.body);
    assert_eq!(stored(&app, device).await, 0);
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": [], "last_resort": short }),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
    let long = STANDARD.encode(with_not_after(&good, now + 62 * day));
    let r = upload_own(
        &app,
        &ana,
        device,
        json!({ "key_packages": [long], "last_resort": null }),
    )
    .await;
    assert_eq!(r.status, 204, "{}", r.body);
}

/// Rows stored with a lifetime already past (written before a clock change, or behind the
/// server's back) are never served: an expired one-time package is deleted and the next one
/// taken, and an expired last-resort package is kept but not served.
#[tokio::test]
async fn expired_packages_never_served() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    let (device, pair, _) = active_device_keyed(&app, &bob, "b").await;
    let (list, last) = make_packages(&pair, bob.id, device, 1);
    let now = u64::try_from(now_ms() / 1000).unwrap();
    let expired = with_not_after(&STANDARD.decode(&list[0]).unwrap(), now - 60);
    let expired_last = with_not_after(&STANDARD.decode(&last).unwrap(), now - 60);
    let fresh = make_packages(&pair, bob.id, device, 1).0.remove(0);
    let first = app.seeds.next_id().unwrap().as_i64();
    for (id, bytes, last_resort) in [
        (first, expired, false),
        (first + 1, STANDARD.decode(&fresh).unwrap(), false),
        (first + 2, expired_last, true),
    ] {
        sqlx::query(
            "INSERT INTO key_packages (id, device_id, key_package, last_resort) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(id)
        .bind(device)
        .bind(bytes)
        .bind(last_resort)
        .execute(&app.db.owner)
        .await
        .unwrap();
    }
    let r = claim(&app, &ana, bob.id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["packages"][0]["key_package"], fresh, "{}", r.body);
    // The expired one-time package went with the take; the expired last-resort one stays.
    assert_eq!(stored(&app, device).await, 1);
    let r = claim(&app, &ana, bob.id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["packages"], json!([]), "{}", r.body);
}

/// One account claims one user's packages at most 5 times at once and then one an hour, so it
/// cannot empty a device's stock; another account still claims (DECISIONS Revision 47).
#[tokio::test]
async fn claims_per_pair_are_limited() {
    let _slot = db_slot().await;
    let app = app_with_rules(
        sn_db::db_or_skip!(),
        &configured_rule_only(RateAction::KeyPackageClaim),
    );
    let ana = seed(&app, "ana").await;
    let cleo = seed(&app, "cleo").await;
    let bob = seed(&app, "bob").await;
    let (device, _, _) = stocked_device(&app, &bob, 20).await;
    for n in 0..5 {
        let r = claim(&app, &ana, bob.id).await;
        assert_eq!(r.status, 200, "claim {n}: {}", r.body);
    }
    let r = claim(&app, &ana, bob.id).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    assert_eq!(stored(&app, device).await, 20 - 5 + 1);
    let r = claim(&app, &cleo, bob.id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["packages"].as_array().unwrap().len(), 1);
}

/// A claim of one's own user serves one's other active devices, never the session's own.
#[tokio::test]
async fn own_claim_leaves_out_the_calling_device() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let (mine, _, _) = stocked_device(&app, &ana, 1).await;
    let (other, _, _) = stocked_device(&app, &ana, 1).await;
    let session = session_for(&app, &ana, mine);
    let r = claim(&app, &session, ana.id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let served: Vec<&str> = r.body["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["device_id"].as_str().unwrap())
        .collect();
    assert_eq!(served, vec![other.to_string()]);
}

/// A claim held mid way (stopped at its first take by a lock on the key package table) holds
/// nothing a revocation needs: the revocation answers at once, and a claim sent after it serves
/// nothing of the device.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revocation_never_waits_for_a_claim() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    // A second device without packages keeps bob in the claim's reach once the first is revoked.
    active_device(&app, &bob, "keeper").await;
    let (device, _, _) = stocked_device(&app, &bob, 3).await;
    let mut holder = app.db.owner.begin().await.unwrap();
    sqlx::query("LOCK TABLE key_packages IN EXCLUSIVE MODE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let router = app.router.clone();
    let (sid, target) = (ana.sid.clone(), bob.id);
    let claiming = tokio::spawn(async move {
        send(
            &router,
            request(
                "POST",
                &format!("/api/v1/users/{target}/key-packages/claim"),
                Some(&json!({})),
                Some(&sid),
            ),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!claiming.is_finished(), "the claim must be held mid way");
    let revoked = tokio::time::timeout(Duration::from_secs(5), revoke(&app, &bob, device)).await;
    let answered = revoked.is_ok();
    holder.commit().await.unwrap();
    assert!(answered, "the revocation waited for a claim in flight");
    assert_eq!(revoked.unwrap().status, 204);
    assert_eq!(claiming.await.unwrap().status, 200);
    let r = claim(&app, &ana, bob.id).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.body["packages"], json!([]));
}

/// Revocations racing claims: a claim sent after the revocation answered never serves the
/// device, every package served was served once, and no deadlock occurs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoke_racing_claims() {
    let _slot = db_slot_alone().await;
    let app = app(sn_db::db_or_skip!());
    let ana = seed(&app, "ana").await;
    let bob = seed(&app, "bob").await;
    active_device(&app, &bob, "keeper").await;
    let deadlocks_before = deadlocks(&app).await;
    let mut served = HashSet::new();
    for _ in 0..10 {
        let (device, _, _) = stocked_device(&app, &bob, 5).await;
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut tasks = Vec::new();
        for _ in 0..6 {
            let router = app.router.clone();
            let done = done.clone();
            let (sid, target) = (ana.sid.clone(), bob.id);
            tasks.push(tokio::spawn(async move {
                let after = done.load(std::sync::atomic::Ordering::SeqCst);
                let r = send(
                    &router,
                    request(
                        "POST",
                        &format!("/api/v1/users/{target}/key-packages/claim"),
                        Some(&json!({})),
                        Some(&sid),
                    ),
                )
                .await;
                (after, r)
            }));
        }
        let r = revoke(&app, &bob, device).await;
        assert_eq!(r.status, 204, "{}", r.body);
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        for task in tasks {
            let (after, r) = task.await.unwrap();
            assert_eq!(r.status, 200, "{}", r.body);
            for p in r.body["packages"].as_array().unwrap() {
                assert!(!after, "a claim sent after the revocation served {p}");
                let package = p["key_package"].as_str().unwrap().to_owned();
                let is_last_resort = scalar(
                    &app,
                    &format!(
                        "SELECT count(*) FROM key_packages WHERE last_resort AND key_package = decode('{}', 'base64')",
                        package
                    ),
                )
                .await
                    == 1;
                assert!(
                    served.insert(package) || is_last_resort,
                    "a one-time package served twice"
                );
            }
        }
        let r = claim(&app, &ana, bob.id).await;
        assert_eq!(r.body["packages"], json!([]), "{}", r.body);
        // Stand in for the rotation the revocation asks for, so the next device certifies.
        exec(
            &app,
            &format!(
                "UPDATE identities SET rotation_due = false WHERE user_id = {}",
                bob.id
            ),
        )
        .await;
    }
    assert_eq!(deadlocks(&app).await, deadlocks_before);
}

/// An unknown user, an inactive one, one the caller blocks, one who blocks the caller, a minor
/// who does not follow the caller, a caller under a day old who is not a mutual follower, a user
/// with no device to list and a user with no identity: one status, one body, the same
/// statements, and one claim of each rate rule each: the pair's then refuses the 6th claim of
/// that target, the caller's the 31st claim of any (THREAT-MODEL T61).
#[tokio::test]
async fn claim_denied_looks_missing() {
    let _slot = db_slot().await;
    let app = app_with_rules(
        sn_db::db_or_skip!(),
        &configured_rule_only(RateAction::KeyPackageClaim),
    );
    let target = seed(&app, "target").await;
    active_device(&app, &target, "t").await;
    let inactive = seed(&app, "inactive").await;
    let minor = seed(&app, "minor").await;
    let bare = seed(&app, "bare").await;
    let ghost = seed(&app, "ghost").await;
    for u in [&inactive, &minor, &ghost] {
        active_device(&app, u, "x").await;
    }
    exec(
        &app,
        &format!(
            "UPDATE users SET state = 1 WHERE id = {}; \
             UPDATE users SET adult_from = current_date + 365 WHERE id = {}; \
             DELETE FROM identities WHERE user_id = {}",
            inactive.id, minor.id, ghost.id
        ),
    )
    .await;
    let mut cases = Vec::new();
    for (what, target_id) in [
        ("unknown", 999_999_i64),
        ("inactive", inactive.id),
        ("blocked by the caller", target.id),
        ("blocking the caller", target.id),
        ("a minor not following the caller", minor.id),
        ("a new caller, not a mutual follower", target.id),
        ("a user with no device", bare.id),
        ("a user with no identity", ghost.id),
    ] {
        let caller = seed(&app, &format!("caller{}", cases.len())).await;
        match what {
            "blocked by the caller" => {
                exec(
                    &app,
                    &format!(
                        "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
                        caller.id, target.id
                    ),
                )
                .await
            }
            "blocking the caller" => {
                exec(
                    &app,
                    &format!(
                        "INSERT INTO blocks (blocker_id, blocked_id) VALUES ({}, {})",
                        target.id, caller.id
                    ),
                )
                .await
            }
            "a new caller, not a mutual follower" => {
                exec(
                    &app,
                    &format!(
                        "UPDATE users SET created_at = now() - interval '1 hour' WHERE id = {}; \
                         INSERT INTO follows (follower_id, followee_id) VALUES ({}, {})",
                        caller.id, caller.id, target.id
                    ),
                )
                .await
            }
            _ => {}
        }
        cases.push((what, caller, target_id));
    }
    // A first request of each session may touch it; warm each up on an unknown user, which
    // also spends one claim of each budget.
    for (_, caller, _) in &cases {
        assert_eq!(claim(&app, caller, 999_998).await.status, 404);
    }
    let mut seen: Vec<(&str, String, Vec<String>)> = Vec::new();
    for (what, caller, target_id) in &cases {
        let (r, statements) = statements_of(claim(&app, caller, *target_id)).await;
        assert_eq!(r.status, 404, "{what}: {} {statements:?}", r.body);
        assert!(!statements.is_empty(), "no statement was seen for {what}");
        seen.push((what, r.body.to_string(), statements));
    }
    for (what, body, statements) in &seen[1..] {
        assert_eq!(body, &seen[0].1, "{what} body against unknown");
        assert_eq!(statements, &seen[0].2, "{what} statements against unknown");
    }
    // One claim of each pair spent: four more pass the pair's rule and the 6th is refused, for
    // every case alike. Then the caller's rule, at 7 claims, takes 23 more of fresh targets and
    // refuses the 31st.
    for (what, caller, target_id) in &cases {
        for i in 0..4 {
            let r = claim(&app, caller, *target_id).await;
            assert_eq!(r.status, 404, "{what} claim {i}: {}", r.body);
        }
        let r = claim(&app, caller, *target_id).await;
        assert_eq!(r.status, 429, "{what} pair: {}", r.body);
        assert_eq!(r.body["error"]["extra"]["limit"], "rate");
        for i in 0..23 {
            let r = claim(&app, caller, 900_000 + i).await;
            assert_eq!(
                r.status, 404,
                "{what} claim {i} of a fresh target: {}",
                r.body
            );
        }
        let r = claim(&app, caller, 800_000).await;
        assert_eq!(r.status, 429, "{what} caller: {}", r.body);
        assert_eq!(r.body["error"]["extra"]["limit"], "rate");
    }
}

/// The claim's gate and `Graph::may_message` agree on every relationship the gate reads: a
/// claim answers 200 exactly when the graph does not deny the pair.
#[tokio::test]
async fn claim_gate_matches_may_message() {
    let _slot = db_slot().await;
    let app = app(sn_db::db_or_skip!());
    let a = seed(&app, "ana").await;
    let b = seed(&app, "bob").await;
    active_device(&app, &b, "b").await;
    let (ai, bi) = (a.id, b.id);
    let mut checked = 0;
    for blocks in ["", "a", "b"] {
        for follows in ["", "a", "b", "ab"] {
            for minor in [false, true] {
                for new_caller in [false, true] {
                    for inactive in [false, true] {
                        let mut sql = format!(
                            "DELETE FROM blocks WHERE blocker_id IN ({ai}, {bi}); \
                             DELETE FROM follows WHERE follower_id IN ({ai}, {bi}); \
                             UPDATE users SET adult_from = current_date - 3650, state = 0, \
                               created_at = now() - interval '40 days' WHERE id IN ({ai}, {bi});"
                        );
                        if blocks == "a" {
                            sql += &format!("INSERT INTO blocks VALUES ({ai}, {bi});");
                        }
                        if blocks == "b" {
                            sql += &format!("INSERT INTO blocks VALUES ({bi}, {ai});");
                        }
                        if follows.contains('a') {
                            sql += &format!(
                                "INSERT INTO follows (follower_id, followee_id) VALUES ({ai}, {bi});"
                            );
                        }
                        if follows.contains('b') {
                            sql += &format!(
                                "INSERT INTO follows (follower_id, followee_id) VALUES ({bi}, {ai});"
                            );
                        }
                        if minor {
                            sql += &format!(
                                "UPDATE users SET adult_from = current_date + 365 WHERE id = {bi};"
                            );
                        }
                        if new_caller {
                            sql += &format!(
                                "UPDATE users SET created_at = now() - interval '1 hour' WHERE id = {ai};"
                            );
                        }
                        if inactive {
                            sql += &format!("UPDATE users SET state = 1 WHERE id = {bi};");
                        }
                        exec(&app, &sql).await;
                        let graph = app.graph.may_message(a.id(), b.id()).await.unwrap();
                        let r = claim(&app, &a, bi).await;
                        let what = format!(
                            "blocks {blocks:?} follows {follows:?} minor {minor} new {new_caller} inactive {inactive}"
                        );
                        if graph == MessagePermission::Denied {
                            assert_eq!(r.status, 404, "{what}: {}", r.body);
                        } else {
                            assert_eq!(r.status, 200, "{what}: {}", r.body);
                        }
                        checked += 1;
                    }
                }
            }
        }
    }
    assert_eq!(checked, 96);
}

/// Upload and count spend the `device` rule, with registration and revocation.
#[tokio::test]
async fn key_package_routes_spend_the_device_rule() {
    let _slot = db_slot().await;
    let app = app_with_rules(sn_db::db_or_skip!(), &device_rule_only());
    let ana = seed(&app, "ana").await;
    // The registration spends one of the burst of 10.
    let (device, pair, _) = active_device_keyed(&app, &ana, "a").await;
    let (list, _) = make_packages(&pair, ana.id, device, 5);
    for p in &list {
        let r = upload_own(
            &app,
            &ana,
            device,
            json!({ "key_packages": [p], "last_resort": null }),
        )
        .await;
        assert_eq!(r.status, 204, "{}", r.body);
    }
    let path = format!("/devices/{device}/key-packages/count");
    for _ in 0..4 {
        assert_eq!(call(&app, "GET", &path, None, &ana).await.status, 200);
    }
    let r = call(&app, "GET", &path, None, &ana).await;
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.body["error"]["extra"]["limit"], "rate");
}
