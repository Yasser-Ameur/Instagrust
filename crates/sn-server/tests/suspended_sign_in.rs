#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

//! The sign in refusal of a suspended account carries the user's statement, and only after the
//! credentials verified (DECISIONS Revisions 44 and 48).

mod common;

use common::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_suspended_sign_in_carries_the_statement() {
    let Some(env) = Env::new("suspended").await else {
        return;
    };
    let app = env.app().clone();
    let ana = signup(&app, "ana").await;
    let mia = signup(&app, "mia").await;
    signup(&app, "bob").await;
    let (mia_id, bob_id) = (env.id_of("mia").await, env.id_of("bob").await);
    env.exec(&format!("UPDATE users SET role = 1 WHERE id = {mia_id}"))
        .await;

    let report = call(
        &app,
        "POST",
        "/api/v1/reports",
        Some(&ana),
        Some(json!({
            "target_type": "user", "target_id": bob_id.to_string(),
            "category": "terms_harassment", "explanation": "He keeps writing to me.",
        })),
    )
    .await;
    assert_eq!(report.status, 201, "{}", report.body);
    let report_id = report.body["id"].as_str().unwrap().to_owned();

    // Before the decision a sign in works, and so a wrong password is the plain 401.
    let before = login(&app, "bob").await;
    assert_eq!(before.status, 200, "{}", before.body);

    let decided = call(
        &app,
        "POST",
        "/api/v1/mod/actions",
        Some(&mia),
        Some(json!({
            "target_type": "user", "target_id": bob_id.to_string(),
            "action": "suspend_user", "ground": "terms",
            "reference": "Terms of service 4.2", "facts": "Repeated unwanted messages.",
            "report_ids": [report_id],
        })),
    )
    .await;
    assert_eq!(decided.status, 201, "{}", decided.body);

    let refused = login(&app, "bob").await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert_eq!(refused.body["error"]["code"], "forbidden");
    let statement = &refused.body["error"]["extra"]["statement"];
    assert_eq!(statement["action"], "suspend_user", "{}", refused.body);
    assert_eq!(statement["facts"], "Repeated unwanted messages.");
    assert_eq!(statement["reference"], "Terms of service 4.2");
    assert_eq!(statement["duration"], "until further notice");
    assert!(statement["redress"].is_string(), "{}", refused.body);
    assert!(refused.sid.is_none(), "a refusal sets no session");

    // The statement is shown to nobody who does not hold the password: a wrong one, a name that
    // does not exist and a name that cannot be one all get the plain 401 of any wrong sign in.
    for (name, password) in [
        ("bob", "wrong password here"),
        ("nobody", PASSWORD),
        ("b", PASSWORD),
    ] {
        let r = call(
            &app,
            "POST",
            "/api/v1/auth/login/password",
            None,
            Some(json!({"username": name, "password": password})),
        )
        .await;
        assert_eq!(r.status, 401, "{name}: {}", r.body);
        assert!(r.body["error"].get("extra").is_none(), "{name}: {}", r.body);
    }

    // A user who is not suspended is not given someone else's statement, and one suspended by
    // no decision has none to carry: the refusal is the one sn-accounts gives.
    env.exec(&format!(
        "DELETE FROM statements_of_reasons WHERE user_id = {bob_id}"
    ))
    .await;
    let bare = login(&app, "bob").await;
    assert_eq!(bare.status, 403, "{}", bare.body);
    assert!(bare.body["error"].get("extra").is_none(), "{}", bare.body);
    env.finish().await;
}
