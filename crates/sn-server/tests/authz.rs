#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "tests fail by panicking"
)]

//! `authz_new_routes`: every route sn-safety and sn-devices mount, as a signed
//! out caller, a plain user, a moderator, an admin, a suspended user and a user pending
//! deletion. The routes come from the routers' own source, so a route added later without a row
//! in `ROWS` fails the test.

mod common;

use std::collections::BTreeSet;

use common::*;
use serde_json::json;

/// Who may call a route, as far as the refusals before its handler go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    /// Anyone, signed in or not.
    Public,
    /// A signed in user.
    User,
    /// A moderator or an admin.
    Staff,
}

use Class::{Public, Staff, User};

/// Every route: its class, and the status a caller the class lets through gets for the request
/// the test sends (an empty JSON object for a body, the id 1 in every path): the answer of the
/// handler's own checks, which proves the caller got past the refusals before it.
const ROWS: &[(&str, &str, Class, u16)] = &[
    ("POST", "/notices", Public, 400),
    ("GET", "/notices/{notice_id}", Public, 404),
    ("POST", "/reports", User, 400),
    ("GET", "/me/statements", User, 200),
    ("GET", "/me/statements/{statement_id}", User, 404),
    ("GET", "/mod/queue", Staff, 200),
    ("POST", "/mod/reports/{report_id}/target", Staff, 400),
    ("GET", "/mod/posts/{post_id}", Staff, 404),
    ("GET", "/mod/instants/{instant_id}", Staff, 404),
    ("POST", "/mod/actions", Staff, 400),
    ("GET", "/mod/audit", Staff, 200),
    ("GET", "/me/identity/escrow", User, 200),
    ("POST", "/me/identity/rotate", User, 400),
    ("POST", "/me/identity/reset", User, 400),
    ("POST", "/devices", User, 400),
    ("PUT", "/devices/{device_id}/certificate", User, 400),
    ("GET", "/me/devices", User, 200),
    ("DELETE", "/me/devices/{device_id}", User, 404),
    ("GET", "/users/{user_id}/devices", User, 404),
    ("POST", "/devices/{device_id}/key-packages", User, 400),
    ("GET", "/devices/{device_id}/key-packages/count", User, 404),
    ("POST", "/users/{user_id}/key-packages/claim", User, 404),
    ("PUT", "/devices/{device_id}/history", User, 400),
    ("GET", "/devices/{device_id}/history", User, 404),
    ("PUT", "/devices/{device_id}/link-hello", User, 400),
    ("GET", "/devices/{device_id}/link-hello", User, 404),
    ("DELETE", "/devices/{device_id}/link-hello", User, 404),
    ("PUT", "/devices/{device_id}/link-reveal", User, 400),
    ("GET", "/devices/{device_id}/link-reveal", User, 404),
    ("PUT", "/me/backup", User, 400),
    ("GET", "/me/backup", User, 404),
    ("DELETE", "/me/backup", User, 403),
    ("POST", "/conversations", User, 400),
    ("GET", "/conversations", User, 200),
    ("GET", "/conversations/{conversation_id}", User, 404),
    ("POST", "/conversations/{conversation_id}/reopen", User, 400),
    (
        "POST",
        "/conversations/{conversation_id}/members",
        User,
        400,
    ),
    (
        "POST",
        "/conversations/{conversation_id}/members/{user_id}/remove",
        User,
        404,
    ),
    ("POST", "/conversations/{conversation_id}/accept", User, 404),
    (
        "POST",
        "/conversations/{conversation_id}/decline",
        User,
        404,
    ),
    ("POST", "/conversations/{conversation_id}/leave", User, 404),
    (
        "POST",
        "/conversations/{conversation_id}/messages",
        User,
        400,
    ),
    (
        "GET",
        "/conversations/{conversation_id}/messages",
        User,
        400,
    ),
    ("POST", "/conversations/{conversation_id}/ack", User, 400),
    ("GET", "/devices/{device_id}/welcomes", User, 404),
    (
        "DELETE",
        "/devices/{device_id}/welcomes/{welcome_id}",
        User,
        404,
    ),
    ("GET", "/devices/{device_id}/pending-adds", User, 404),
    (
        "POST",
        "/conversations/{conversation_id}/pending-adds/{device_id}/claim",
        User,
        400,
    ),
    ("POST", "/conversations/{conversation_id}/rejoin", User, 400),
    ("POST", "/attachments", User, 400),
    ("POST", "/uploads", User, 400),
    ("PUT", "/uploads/{upload_id}", User, 400),
    ("DELETE", "/uploads/{upload_id}", User, 404),
    ("POST", "/uploads/{upload_id}/complete", User, 404),
    ("GET", "/media/{media_id}", User, 404),
    ("GET", "/me/storage", User, 200),
    ("POST", "/me/export", User, 202),
    ("GET", "/me/export/{export_id}", User, 404),
    // The test sends no body and no content type for a DELETE: the extractor answers first.
    ("DELETE", "/me", User, 415),
    // Last: the pending user's restore succeeds and makes them active, so no row after it may
    // expect the refusals of a pending account.
    ("POST", "/me/restore", User, 404),
];

/// The `(method, path)` of every `.route(` of a router's source: the path literal, and each of
/// `get(`, `post(`, `put(`, `delete(` and `patch(` among its arguments.
fn routes_of(source: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find(".route(") {
        let after = &rest[at + ".route(".len()..];
        let open = after.find('"').unwrap();
        let close = open + 1 + after[open + 1..].find('"').unwrap();
        let path = after[open + 1..close].to_owned();
        // The arguments run to the parenthesis that closes `.route(`.
        let mut depth = 1;
        let mut end = close + 1;
        for (i, c) in after[close + 1..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = close + 1 + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let args = &after[close + 1..end];
        for method in ["get", "post", "put", "delete", "patch"] {
            let needle = format!("{method}(");
            let mut from = 0;
            while let Some(i) = args[from..].find(&needle) {
                let i = from + i;
                let before = args[..i].chars().next_back();
                if !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == ':') {
                    found.push((method.to_uppercase(), path.clone()));
                }
                from = i + needle.len();
            }
        }
        rest = &after[end..];
    }
    found
}

fn mounted_routes() -> BTreeSet<(String, String)> {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut all = BTreeSet::new();
    for file in [
        "sn-safety/src/routes.rs",
        "sn-devices/src/routes.rs",
        "sn-chat/src/routes.rs",
        "sn-chat/src/msgroutes.rs",
        "sn-media/src/upload.rs",
        "sn-privacy/src/routes.rs",
    ] {
        let source = std::fs::read_to_string(base.join(file)).unwrap();
        let found = routes_of(&source);
        assert!(!found.is_empty(), "no route found in {file}");
        all.extend(found);
    }
    all
}

#[test]
fn every_mounted_route_has_a_row() {
    let table: BTreeSet<(String, String)> = ROWS
        .iter()
        .map(|(m, p, _, _)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    let mounted = mounted_routes();
    let missing: Vec<_> = mounted.difference(&table).collect();
    let stale: Vec<_> = table.difference(&mounted).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "routes without a row: {missing:?}; rows without a route: {stale:?}"
    );
}

/// The chat rows of DESIGN 4.4.3 are the chat routes sn-chat mounts: a route in the table that
/// no router serves, or one served that the table lacks, is a defect.
#[test]
fn chat_routes_match_the_design_table() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let design = std::fs::read_to_string(base.join("../docs/spec/DESIGN.md")).unwrap();
    let chat_path = |p: &str| {
        p.starts_with("/conversations")
            || p == "/attachments"
            || p.starts_with("/devices/{device_id}/welcomes")
            || p == "/devices/{device_id}/pending-adds"
    };
    let mut in_design = BTreeSet::new();
    for line in design.lines() {
        let Some(rest) = line.strip_prefix("| ") else {
            continue;
        };
        let Some((method, rest)) = rest.split_once(' ') else {
            continue;
        };
        if !["GET", "POST", "PUT", "DELETE", "PATCH"].contains(&method) {
            continue;
        }
        let path = rest.split(['?', ' ']).next().unwrap();
        if chat_path(path) {
            in_design.insert((method.to_owned(), path.to_owned()));
        }
    }
    let mut mounted = BTreeSet::new();
    for file in ["sn-chat/src/routes.rs", "sn-chat/src/msgroutes.rs"] {
        mounted.extend(routes_of(
            &std::fs::read_to_string(base.join(file)).unwrap(),
        ));
    }
    assert_eq!(in_design.len(), 18, "{in_design:?}");
    assert_eq!(in_design, mounted);
}

/// The path of a row with id 1 for every parameter.
fn concrete(path: &str) -> String {
    let mut out = String::new();
    let mut in_param = false;
    for c in path.chars() {
        match c {
            '{' => {
                in_param = true;
                out.push('1');
            }
            '}' => in_param = false,
            c if !in_param => out.push(c),
            _ => {}
        }
    }
    format!("/api/v1{out}")
}

struct Actor {
    label: &'static str,
    sid: Option<String>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authz_new_routes() {
    let Some(env) = Env::new("authz").await else {
        return;
    };
    let app = env.app().clone();
    let user = signup(&app, "ana").await;
    let moderator = signup(&app, "mia").await;
    let admin = signup(&app, "adm").await;
    signup(&app, "sue").await;
    signup(&app, "dan").await;
    let (mod_id, admin_id) = (env.id_of("mia").await, env.id_of("adm").await);
    let (sus_id, del_id) = (env.id_of("sue").await, env.id_of("dan").await);
    env.exec(&format!("UPDATE users SET role = 1 WHERE id = {mod_id}"))
        .await;
    env.exec(&format!("UPDATE users SET role = 2 WHERE id = {admin_id}"))
        .await;
    // Suspended: the state and every session ended, as `Accounts::suspend` leaves it.
    let suspended = login(&app, "sue").await.sid.unwrap();
    env.exec(&format!(
        "UPDATE users SET state = 1 WHERE id = {sus_id}; \
         UPDATE sessions SET ended_at = now() WHERE user_id = {sus_id}"
    ))
    .await;
    // Pending deletion: marked, sessions ended, then signed in again, which the layer allows.
    env.exec(&format!(
        "UPDATE users SET state = 2, deletion_due_at = now() + interval '14 days' \
         WHERE id = {del_id}; UPDATE sessions SET ended_at = now() WHERE user_id = {del_id}"
    ))
    .await;
    let pending = login(&app, "dan").await;
    assert_eq!(pending.status, 200, "{}", pending.body);
    let pending = pending.sid.unwrap();

    let actors = [
        Actor {
            label: "signed out",
            sid: None,
        },
        Actor {
            label: "user",
            sid: Some(user),
        },
        Actor {
            label: "moderator",
            sid: Some(moderator),
        },
        Actor {
            label: "admin",
            sid: Some(admin),
        },
        Actor {
            label: "suspended",
            sid: Some(suspended),
        },
        Actor {
            label: "pending deletion",
            sid: Some(pending),
        },
    ];
    let mut wrong = Vec::new();
    for (method, template, class, passes) in ROWS {
        let path = concrete(template);
        let path = if *template == "/notices/{notice_id}" {
            format!("{path}?token=nope")
        } else {
            path
        };
        for actor in &actors {
            let expected = match (actor.label, class) {
                // The one route among these that a pending account may call: the restore.
                ("pending deletion", _) if (*method, *template) == ("POST", "/me/restore") => 200,
                ("pending deletion", _) => 403,
                ("signed out" | "suspended", Public) => *passes,
                ("signed out" | "suspended", _) => 401,
                ("user", Staff) => 403,
                _ => *passes,
            };
            let body = (*method != "GET" && *method != "DELETE").then(|| json!({}));
            let resp = call(&app, method, &path, actor.sid.as_deref(), body).await;
            if resp.status != expected {
                wrong.push(format!(
                    "{method} {template} as {}: {} (expected {expected}): {}",
                    actor.label, resp.status, resp.body
                ));
            }
        }
    }
    env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
