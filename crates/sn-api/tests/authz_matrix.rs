#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! `authz_matrix` (THREAT-MODEL section 9, rule of section 6): for every route of DESIGN 4.4.3
//! and every WebSocket client frame, and for every relationship (self, follower, stranger,
//! blocked, blocker, private not followed, minor, moderator, signed out, foreign device), the
//! status or the frame outcome matches the rule of section 6.
//!
//! Three tables. `ROUTES` lists every route of the design with its class, and a test reads the
//! design's own table to prove no route is missing from it or invented. The route matrix sends
//! each route as each kind of caller. The relationship matrix sends the routes that name an
//! object to every relationship the object's rule distinguishes. The socket matrix opens real
//! WebSockets against the application on a port.
//!
//! `GET /metrics` is served on the metrics port, not by the application, and is listed as
//! `UNMOUNTED` with the development media host.

mod common;
mod hard;

use std::collections::BTreeSet;

use common::*;
use hard::*;
use serde_json::{Value, json};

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

/// Every route of DESIGN 4.4.3 (below `/api/v1`, except `/m/`), in the design's order.
const ROUTES: &[(&str, &str, Class)] = &[
    ("POST", "/auth/signup/password", Public),
    ("POST", "/auth/signup/passkey/start", Public),
    ("POST", "/auth/signup/passkey/finish", Public),
    ("POST", "/auth/login/password", Public),
    ("POST", "/auth/login/passkey/start", Public),
    ("POST", "/auth/login/passkey/finish", Public),
    ("POST", "/auth/recover", Public),
    ("POST", "/auth/logout", User),
    ("GET", "/me", User),
    ("PATCH", "/me", User),
    ("POST", "/me/password", User),
    ("POST", "/me/recovery-codes", User),
    ("GET", "/me/passkeys", User),
    ("POST", "/me/step-up/passkey/start", User),
    ("POST", "/me/step-up/passkey/finish", User),
    ("GET", "/me/security-events", User),
    ("POST", "/me/passkeys/start", User),
    ("POST", "/me/passkeys/finish", User),
    ("DELETE", "/me/passkeys/{credential_id}", User),
    ("GET", "/me/sessions", User),
    ("DELETE", "/me/sessions/{session_id}", User),
    ("GET", "/users/by-username/{username}", User),
    ("GET", "/users/{user_id}/followers", User),
    ("GET", "/users/{user_id}/following", User),
    ("PUT", "/users/{user_id}/follow", User),
    ("DELETE", "/users/{user_id}/follow", User),
    ("GET", "/search/users", User),
    ("GET", "/suggestions/popular-users", User),
    ("GET", "/notifications", User),
    ("GET", "/notifications/unread-count", User),
    ("POST", "/notifications/read", User),
    ("GET", "/me/follow-requests", User),
    ("POST", "/me/follow-requests/{user_id}/approve", User),
    ("DELETE", "/me/follow-requests/{user_id}", User),
    ("PUT", "/me/blocks/{user_id}", User),
    ("DELETE", "/me/blocks/{user_id}", User),
    ("GET", "/me/blocks", User),
    ("PUT", "/me/mutes/{user_id}", User),
    ("DELETE", "/me/mutes/{user_id}", User),
    ("GET", "/me/mutes", User),
    ("DELETE", "/me/followers/{user_id}", User),
    ("POST", "/posts", User),
    ("GET", "/posts/{post_id}", User),
    ("DELETE", "/posts/{post_id}", User),
    ("GET", "/users/{user_id}/posts", User),
    ("GET", "/users/{user_id}/stories", User),
    ("PUT", "/me/avatar", User),
    ("PUT", "/posts/{post_id}/like", User),
    ("DELETE", "/posts/{post_id}/like", User),
    ("POST", "/posts/{post_id}/not-interested", User),
    ("POST", "/posts/{post_id}/share", User),
    ("GET", "/posts/{post_id}/comments", User),
    ("POST", "/posts/{post_id}/comments", User),
    ("DELETE", "/comments/{comment_id}", User),
    ("GET", "/stream/counters", User),
    ("GET", "/feed/home", User),
    ("GET", "/feed/reels", User),
    ("GET", "/stories/tray", User),
    ("GET", "/notes", User),
    ("PUT", "/me/note", User),
    ("DELETE", "/me/note", User),
    ("GET", "/me/note/likes", User),
    ("PUT", "/notes/{note_id}/like", User),
    ("DELETE", "/notes/{note_id}/like", User),
    ("GET", "/instants", User),
    ("GET", "/instants/{instant_id}", User),
    ("POST", "/instants/{instant_id}/open", User),
    ("PUT", "/instants/{instant_id}/reaction", User),
    ("GET", "/me/instants", User),
    ("POST", "/me/instants", User),
    ("GET", "/me/instants/settings", User),
    ("PUT", "/me/instants/settings", User),
    ("GET", "/me/instants/{instant_id}", User),
    ("GET", "/me/instants/{instant_id}/photo", User),
    ("DELETE", "/me/instants/{instant_id}", User),
    ("POST", "/me/instants/{instant_id}/unsend", User),
    ("POST", "/events/views", User),
    ("POST", "/uploads", User),
    ("PUT", "/uploads/{upload_id}", User),
    ("HEAD", "/uploads/{upload_id}", User),
    ("DELETE", "/uploads/{upload_id}", User),
    ("POST", "/uploads/{upload_id}/complete", User),
    ("GET", "/media/{media_id}", User),
    ("GET", "/me/storage", User),
    ("GET", "/me/identity/escrow", User),
    ("POST", "/me/identity/rotate", User),
    ("POST", "/me/identity/reset", User),
    ("POST", "/devices", User),
    ("PUT", "/devices/{device_id}/certificate", User),
    ("GET", "/me/devices", User),
    ("DELETE", "/me/devices/{device_id}", User),
    ("GET", "/users/{user_id}/devices", User),
    ("POST", "/devices/{device_id}/key-packages", User),
    ("GET", "/devices/{device_id}/key-packages/count", User),
    ("POST", "/users/{user_id}/key-packages/claim", User),
    ("PUT", "/devices/{device_id}/history", User),
    ("GET", "/devices/{device_id}/history", User),
    ("PUT", "/devices/{device_id}/link-hello", User),
    ("GET", "/devices/{device_id}/link-hello", User),
    ("DELETE", "/devices/{device_id}/link-hello", User),
    ("PUT", "/devices/{device_id}/link-reveal", User),
    ("GET", "/devices/{device_id}/link-reveal", User),
    ("PUT", "/me/backup", User),
    ("GET", "/me/backup", User),
    ("DELETE", "/me/backup", User),
    ("POST", "/conversations", User),
    ("POST", "/conversations/{conversation_id}/reopen", User),
    ("GET", "/conversations", User),
    ("GET", "/conversations/{conversation_id}", User),
    ("POST", "/conversations/{conversation_id}/members", User),
    (
        "POST",
        "/conversations/{conversation_id}/members/{user_id}/remove",
        User,
    ),
    ("POST", "/conversations/{conversation_id}/accept", User),
    ("POST", "/conversations/{conversation_id}/decline", User),
    ("POST", "/conversations/{conversation_id}/leave", User),
    ("POST", "/conversations/{conversation_id}/messages", User),
    ("GET", "/conversations/{conversation_id}/messages", User),
    ("POST", "/conversations/{conversation_id}/ack", User),
    ("GET", "/devices/{device_id}/welcomes", User),
    ("DELETE", "/devices/{device_id}/welcomes/{welcome_id}", User),
    ("GET", "/devices/{device_id}/pending-adds", User),
    (
        "POST",
        "/conversations/{conversation_id}/pending-adds/{device_id}/claim",
        User,
    ),
    ("POST", "/conversations/{conversation_id}/rejoin", User),
    ("POST", "/attachments", User),
    ("GET", "/ws", User),
    ("POST", "/notices", Public),
    ("GET", "/notices/{notice_id}", Public),
    ("POST", "/reports", User),
    ("GET", "/me/statements", User),
    ("GET", "/me/statements/{statement_id}", User),
    ("GET", "/mod/queue", Staff),
    ("POST", "/mod/reports/{report_id}/target", Staff),
    ("GET", "/mod/posts/{post_id}", Staff),
    ("GET", "/mod/instants/{instant_id}", Staff),
    ("POST", "/mod/actions", Staff),
    ("GET", "/mod/audit", Staff),
    ("GET", "/healthz", Public),
    ("GET", "/readyz", Public),
    ("GET", "/meta", Public),
    ("POST", "/me/export", User),
    ("GET", "/me/export/{export_id}", User),
    ("DELETE", "/me", User),
    // Last: a restore by the pending caller makes them active, so no row after it may expect
    // the refusals of a pending account.
    ("POST", "/me/restore", User),
];

/// The exact status each route answers a caller the class lets through, for the request the
/// matrix sends (an empty JSON object for a body, the id 1 in every path). Measured on the
/// assembled server, so a handler that begins to answer another status, or a refusal that creeps
/// in before it, fails here and not only a 401 or a 403. A user, a moderator and an admin get the
/// same answer on every row they may call, which the measurement showed; `GET /ws` is the socket
/// matrix's.
const EXACT: &[(&str, &str, u16)] = &[
    ("POST", "/auth/signup/password", 400),
    ("POST", "/auth/signup/passkey/start", 400),
    ("POST", "/auth/signup/passkey/finish", 400),
    ("POST", "/auth/login/password", 400),
    ("POST", "/auth/login/passkey/start", 200),
    ("POST", "/auth/login/passkey/finish", 400),
    ("POST", "/auth/recover", 400),
    ("POST", "/auth/logout", 204),
    ("GET", "/me", 200),
    ("PATCH", "/me", 200),
    ("POST", "/me/password", 400),
    ("POST", "/me/recovery-codes", 403),
    ("GET", "/me/passkeys", 200),
    ("POST", "/me/step-up/passkey/start", 404),
    ("POST", "/me/step-up/passkey/finish", 400),
    ("GET", "/me/security-events", 200),
    ("POST", "/me/passkeys/start", 400),
    ("POST", "/me/passkeys/finish", 400),
    ("DELETE", "/me/passkeys/{credential_id}", 403),
    ("GET", "/me/sessions", 200),
    ("DELETE", "/me/sessions/{session_id}", 404),
    ("GET", "/users/by-username/{username}", 404),
    ("GET", "/users/{user_id}/followers", 404),
    ("GET", "/users/{user_id}/following", 404),
    ("PUT", "/users/{user_id}/follow", 404),
    ("DELETE", "/users/{user_id}/follow", 204),
    ("GET", "/search/users", 422),
    ("GET", "/suggestions/popular-users", 200),
    ("GET", "/notifications", 200),
    ("GET", "/notifications/unread-count", 200),
    ("POST", "/notifications/read", 400),
    ("GET", "/me/follow-requests", 200),
    ("POST", "/me/follow-requests/{user_id}/approve", 404),
    ("DELETE", "/me/follow-requests/{user_id}", 204),
    ("GET", "/notes", 200),
    ("PUT", "/me/note", 400),
    ("DELETE", "/me/note", 204),
    ("GET", "/me/note/likes", 200),
    ("PUT", "/notes/{note_id}/like", 404),
    ("DELETE", "/notes/{note_id}/like", 204),
    ("PUT", "/me/blocks/{user_id}", 404),
    ("DELETE", "/me/blocks/{user_id}", 204),
    ("GET", "/me/blocks", 200),
    ("PUT", "/me/mutes/{user_id}", 404),
    ("DELETE", "/me/mutes/{user_id}", 204),
    ("GET", "/me/mutes", 200),
    ("DELETE", "/me/followers/{user_id}", 204),
    ("POST", "/posts", 400),
    ("GET", "/posts/{post_id}", 404),
    ("DELETE", "/posts/{post_id}", 404),
    ("GET", "/users/{user_id}/posts", 404),
    ("GET", "/users/{user_id}/stories", 404),
    ("PUT", "/me/avatar", 400),
    ("PUT", "/posts/{post_id}/like", 400),
    ("DELETE", "/posts/{post_id}/like", 404),
    ("POST", "/posts/{post_id}/not-interested", 400),
    ("POST", "/posts/{post_id}/share", 400),
    ("GET", "/posts/{post_id}/comments", 404),
    ("POST", "/posts/{post_id}/comments", 400),
    ("DELETE", "/comments/{comment_id}", 404),
    ("GET", "/stream/counters", 422),
    ("GET", "/feed/home", 200),
    ("GET", "/feed/reels", 200),
    ("GET", "/stories/tray", 200),
    ("GET", "/instants", 200),
    ("GET", "/instants/{instant_id}", 404),
    ("POST", "/instants/{instant_id}/open", 404),
    ("PUT", "/instants/{instant_id}/reaction", 400),
    ("GET", "/me/instants", 200),
    ("POST", "/me/instants", 400),
    ("GET", "/me/instants/settings", 200),
    ("PUT", "/me/instants/settings", 400),
    ("GET", "/me/instants/{instant_id}", 404),
    ("GET", "/me/instants/{instant_id}/photo", 404),
    ("DELETE", "/me/instants/{instant_id}", 404),
    ("POST", "/me/instants/{instant_id}/unsend", 404),
    ("POST", "/events/views", 400),
    ("POST", "/uploads", 400),
    ("PUT", "/uploads/{upload_id}", 400),
    ("HEAD", "/uploads/{upload_id}", 404),
    ("DELETE", "/uploads/{upload_id}", 404),
    ("POST", "/uploads/{upload_id}/complete", 404),
    ("GET", "/media/{media_id}", 404),
    ("GET", "/me/storage", 200),
    ("GET", "/me/identity/escrow", 200),
    ("POST", "/me/identity/rotate", 400),
    ("POST", "/me/identity/reset", 400),
    ("POST", "/devices", 400),
    ("PUT", "/devices/{device_id}/certificate", 400),
    ("GET", "/me/devices", 200),
    ("DELETE", "/me/devices/{device_id}", 404),
    ("GET", "/users/{user_id}/devices", 404),
    ("POST", "/devices/{device_id}/key-packages", 400),
    ("GET", "/devices/{device_id}/key-packages/count", 404),
    ("POST", "/users/{user_id}/key-packages/claim", 404),
    ("PUT", "/devices/{device_id}/history", 400),
    ("GET", "/devices/{device_id}/history", 404),
    ("PUT", "/devices/{device_id}/link-hello", 400),
    ("GET", "/devices/{device_id}/link-hello", 404),
    ("DELETE", "/devices/{device_id}/link-hello", 404),
    ("PUT", "/devices/{device_id}/link-reveal", 400),
    ("GET", "/devices/{device_id}/link-reveal", 404),
    ("PUT", "/me/backup", 400),
    ("GET", "/me/backup", 404),
    ("DELETE", "/me/backup", 403),
    ("POST", "/conversations", 400),
    ("POST", "/conversations/{conversation_id}/reopen", 400),
    ("GET", "/conversations", 200),
    ("GET", "/conversations/{conversation_id}", 404),
    ("POST", "/conversations/{conversation_id}/members", 400),
    (
        "POST",
        "/conversations/{conversation_id}/members/{user_id}/remove",
        404,
    ),
    ("POST", "/conversations/{conversation_id}/accept", 404),
    ("POST", "/conversations/{conversation_id}/decline", 404),
    ("POST", "/conversations/{conversation_id}/leave", 404),
    ("POST", "/conversations/{conversation_id}/messages", 400),
    ("GET", "/conversations/{conversation_id}/messages", 400),
    ("POST", "/conversations/{conversation_id}/ack", 400),
    ("GET", "/devices/{device_id}/welcomes", 404),
    ("DELETE", "/devices/{device_id}/welcomes/{welcome_id}", 404),
    ("GET", "/devices/{device_id}/pending-adds", 404),
    (
        "POST",
        "/conversations/{conversation_id}/pending-adds/{device_id}/claim",
        400,
    ),
    ("POST", "/conversations/{conversation_id}/rejoin", 400),
    ("POST", "/attachments", 400),
    ("POST", "/notices", 400),
    ("GET", "/notices/{notice_id}", 404),
    ("POST", "/reports", 400),
    ("GET", "/me/statements", 200),
    ("GET", "/me/statements/{statement_id}", 404),
    ("GET", "/mod/queue", 200),
    ("POST", "/mod/reports/{report_id}/target", 400),
    ("GET", "/mod/posts/{post_id}", 404),
    ("GET", "/mod/instants/{instant_id}", 404),
    ("POST", "/mod/actions", 400),
    ("GET", "/mod/audit", 200),
    ("GET", "/healthz", 200),
    ("GET", "/readyz", 200),
    ("GET", "/meta", 200),
    ("POST", "/me/export", 202),
    ("GET", "/me/export/{export_id}", 404),
    ("DELETE", "/me", 415),
    ("POST", "/me/restore", 404),
];

/// The design's routes this matrix does not send: the metrics
/// page of its own port, the development media host (mounted at `/m/`, outside the API).
const UNMOUNTED: &[(&str, &str)] = &[("GET", "/metrics"), ("GET", "/m/{rel_path}")];

/// The `(method, path)` rows of the route tables of DESIGN 4.4.3.
fn design_routes() -> BTreeSet<(String, String)> {
    let design = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/spec/DESIGN.md"),
    )
    .unwrap();
    let start = design.find("#### 4.4.3 Routes").unwrap();
    let end = design.find("#### 4.4.4 Session middleware").unwrap();
    let mut found = BTreeSet::new();
    for line in design[start..end].lines() {
        let line = line.replace("\\|", "\u{1}");
        let Some(rest) = line.strip_prefix("| ") else {
            continue;
        };
        let Some((method, rest)) = rest.split_once(' ') else {
            continue;
        };
        if !["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"].contains(&method) {
            continue;
        }
        let path = rest.split([' ', '?']).next().unwrap();
        found.insert((method.to_owned(), path.to_owned()));
    }
    found
}

#[test]
fn every_route_of_the_design_has_a_row_and_no_row_is_invented() {
    let table: BTreeSet<(String, String)> = ROUTES
        .iter()
        .map(|(m, p, _)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    let skipped: BTreeSet<(String, String)> = UNMOUNTED
        .iter()
        .map(|(m, p)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    let design = design_routes();
    assert!(
        design.len() >= 125,
        "the design table was not read: {}",
        design.len()
    );
    let covered: BTreeSet<_> = table.union(&skipped).cloned().collect();
    let missing: Vec<_> = design.difference(&covered).collect();
    let invented: Vec<_> = covered.difference(&design).collect();
    assert!(
        missing.is_empty() && invented.is_empty(),
        "routes of the design without a row: {missing:?}; rows without a route: {invented:?}"
    );
    assert_eq!(table.len(), ROUTES.len(), "a route is listed twice");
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

/// A request body for a write that no validation turns away before the caller is judged.
fn body_for(method: &str) -> Option<Value> {
    (!matches!(method, "GET" | "DELETE" | "HEAD")).then(|| json!({}))
}

struct Caller {
    label: &'static str,
    /// The user's name, when a new session can be had for them.
    name: Option<&'static str>,
    sid: Option<String>,
}

/// Whether a status is an answer from past the refusals of the caller's standing: not a 401,
/// not a 403 unless the handler asked for a step up, and not a failure of the server, which a
/// 500 or a 503 is whatever the caller.
fn answered(status: u16, code: &str) -> bool {
    status < 500 && status != 401 && (status != 403 || code == "step_up_required")
}

#[test]
fn a_failure_of_the_server_is_not_an_answer_past_the_refusals() {
    for status in [500, 501, 502, 503, 504] {
        assert!(!answered(status, ""), "{status} counted as an answer");
    }
    assert!(!answered(401, ""));
    assert!(!answered(403, "forbidden"));
    for status in [200, 204, 400, 404, 409, 422, 429] {
        assert!(answered(status, ""), "{status} is an answer");
    }
    assert!(answered(403, "step_up_required"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_route_answers_each_kind_of_caller_by_its_class() {
    let Some(env) = Env::new("matrix_routes").await else {
        return;
    };
    let app = env.app();
    let user = person(app, "ana").await;
    let moderator = person(app, "mia").await;
    let admin = person(app, "adm").await;
    let suspended = person(app, "sue").await;
    let live = person(app, "sly").await;
    let pending = person(app, "dan").await;
    env.set_role(&moderator, 1).await;
    env.set_role(&admin, 2).await;
    // Suspended: the state and every session ended, as `Accounts::suspend` leaves it.
    env.exec(&format!(
        "UPDATE users SET state = 1 WHERE id = {0}; \
         UPDATE sessions SET ended_at = now() WHERE user_id = {0}",
        suspended.id
    ))
    .await;
    // Suspended with the session still live: only the state of the user is set, so it is the
    // state check of the session lookup, and not an ended session, that refuses the caller.
    env.exec(&format!(
        "UPDATE users SET state = 1 WHERE id = {}",
        live.id
    ))
    .await;
    // Pending deletion: marked, sessions ended, then signed in again, which the layer allows.
    env.exec(&format!(
        "UPDATE users SET state = 2, deletion_due_at = now() + interval '14 days' WHERE id = {0}; \
         UPDATE sessions SET ended_at = now() WHERE user_id = {0}",
        pending.id
    ))
    .await;
    let pending_sid = login(app, "dan").await;
    let callers = [
        Caller {
            label: "signed out",
            name: None,
            sid: None,
        },
        Caller {
            label: "user",
            name: Some("ana"),
            sid: Some(user.sid.clone()),
        },
        Caller {
            label: "moderator",
            name: Some("mia"),
            sid: Some(moderator.sid.clone()),
        },
        Caller {
            label: "admin",
            name: Some("adm"),
            sid: Some(admin.sid.clone()),
        },
        Caller {
            label: "suspended",
            name: None,
            sid: Some(suspended.sid.clone()),
        },
        Caller {
            label: "suspended, live session",
            name: None,
            sid: Some(live.sid.clone()),
        },
        Caller {
            label: "pending deletion",
            name: Some("dan"),
            sid: Some(pending_sid),
        },
    ];
    let mut wrong = Vec::new();
    let mut sent = 0;
    for (method, template, class) in ROUTES {
        if *template == "/ws" {
            // The socket matrix covers the upgrade.
            continue;
        }
        let path = if *template == "/notices/{notice_id}" {
            format!("{}?token=nope", concrete(template))
        } else {
            concrete(template)
        };
        for caller in &callers {
            // Signing out ends the session that asks, so each caller gets one of its own.
            let own = match (*template, caller.name) {
                ("/auth/logout", Some(name)) => Some(login(app, name).await),
                _ => caller.sid.clone(),
            };
            let resp = call(app, method, &path, own.as_deref(), body_for(method)).await;
            sent += 1;
            let allowed_when_pending = matches!(
                (*method, *template),
                ("GET", "/me") | ("POST", "/auth/logout") | ("POST", "/me/restore")
            );
            // A failure of the server is no answer at all: a 500 or a 503 here is a route that
            // broke, never a pass, whatever status the row expects (see `answered`).
            // A HEAD answer has no body to name its code.
            let code = if *method == "HEAD" {
                String::new()
            } else {
                resp.code()
            };
            let broke = resp.status >= 500 && !answered(resp.status, &code);
            let exact = EXACT
                .iter()
                .find(|(m, p, _)| m == method && p == template)
                .map(|row| row.2)
                .unwrap_or_else(|| panic!("no exact status for {method} {template}"));
            // A pending account's restore works where everyone else's finds nothing to restore.
            let exact_pending = if *template == "/me/restore" {
                200
            } else {
                exact
            };
            let ok = !broke
                && match (caller.label, class) {
                    ("pending deletion", _) if allowed_when_pending => resp.status == exact_pending,
                    ("pending deletion", _) => {
                        resp.status == 403 && (*method == "HEAD" || code == "forbidden")
                    }
                    ("signed out" | "suspended" | "suspended, live session", Public) => {
                        resp.status == exact
                    }
                    ("signed out" | "suspended" | "suspended, live session", _) => {
                        resp.status == 401
                    }
                    ("user", Staff) => (resp.status, resp.code().as_str()) == (403, "forbidden"),
                    _ => resp.status == exact,
                };
            if !ok {
                wrong.push(format!(
                    "{method} {template} as {}: {} {}",
                    caller.label,
                    resp.status,
                    resp.text()
                ));
            }
        }
    }
    env.finish().await;
    assert!(sent >= 7 * 110, "only {sent} requests were sent");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `GET /metrics` is not on the application's listener, whoever asks.
#[tokio::test(flavor = "multi_thread")]
async fn the_metrics_page_is_not_served_by_the_application() {
    let Some(env) = Env::new("matrix_metrics").await else {
        return;
    };
    let user = person(env.app(), "ana").await;
    for path in ["/metrics", "/api/v1/metrics"] {
        for sid in [None, Some(user.sid.as_str())] {
            let resp = call(env.app(), "GET", path, sid, None).await;
            assert_eq!(resp.status, 404, "{path}: {}", resp.text());
        }
    }
    env.finish().await;
}

// The relationship matrix.

/// The viewers of one owner, in the order of the expectations of a row.
const VIEWERS: [&str; 8] = [
    "self",
    "follower",
    "stranger",
    "blocked by the owner",
    "blocker of the owner",
    "minor stranger",
    "moderator",
    "signed out",
];

/// What a row expects of each viewer: a status, in the order of `VIEWERS`.
type Expect = [u16; 8];

/// Visible to everyone but those hidden from the owner.
const OPEN: Expect = [200, 200, 200, 404, 404, 200, 200, 401];
/// Visible to the owner and followers only.
const FOLLOWERS: Expect = [200, 200, 404, 404, 404, 404, 404, 401];
/// Visible to nobody, the owner included.
const NOBODY: Expect = [404, 404, 404, 404, 404, 404, 404, 401];

struct World {
    env: Env,
    olga: Person,
    pia: Person,
    fay: Person,
    sam: Person,
    bob: Person,
    kim: Person,
    mina: Person,
    moderator: Person,
}

impl World {
    /// The session of `viewer` (an index of `VIEWERS`) as seen against `owner`.
    fn sid(&self, owner: &Person, viewer: usize) -> Option<String> {
        let who = match viewer {
            0 => owner,
            1 => &self.fay,
            2 => &self.sam,
            3 => &self.bob,
            4 => &self.kim,
            5 => &self.mina,
            6 => &self.moderator,
            _ => return None,
        };
        Some(who.sid.clone())
    }
}

async fn world(label: &str) -> Option<World> {
    let env = Env::new(label).await?;
    let app = env.app();
    let olga = person(app, "olga").await;
    let pia = person(app, "pia").await;
    let fay = person(app, "fay").await;
    let sam = person(app, "sam").await;
    let bob = person(app, "bob").await;
    let kim = person(app, "kim").await;
    let mina = person_born(app, "mina", &minor_month()).await;
    let moderator = person(app, "mia").await;
    env.set_role(&moderator, 1).await;
    env.make_private(&pia).await;
    for owner in [&olga, &pia] {
        env.follow(&fay, owner).await;
        env.block(owner, &bob).await;
        env.block(&kim, owner).await;
    }
    Some(World {
        env,
        olga,
        pia,
        fay,
        sam,
        bob,
        kim,
        mina,
        moderator,
    })
}

/// Sends one request as each viewer and records every answer that is not the expected one.
#[allow(
    clippy::too_many_arguments,
    reason = "one row of the table: who owns it, the request, and the eight expected statuses"
)]
async fn check_row(
    w: &World,
    wrong: &mut Vec<String>,
    what: &str,
    owner: &Person,
    method: &str,
    path: &str,
    body: Option<Value>,
    expect: Expect,
) {
    for (i, viewer) in VIEWERS.iter().enumerate() {
        let sid = w.sid(owner, i);
        let resp = call(w.env.app(), method, path, sid.as_deref(), body.clone()).await;
        if resp.status != expect[i] {
            wrong.push(format!(
                "{what} as {viewer}: {} {} (expected {}) {method} {path}",
                resp.status,
                resp.text(),
                expect[i]
            ));
        }
    }
}

/// What the profile, the lists, the posts and the stories of a user show each viewer: THREAT-MODEL
/// section 6, rows 1 and 2. The profile of a private user is visible to anyone not hidden from
/// them; their lists, posts and stories to the owner and followers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn profiles_lists_and_posts_follow_the_owner_and_the_relationship() {
    let Some(w) = world("matrix_reads").await else {
        return;
    };
    let mut wrong = Vec::new();
    for (owner, lists) in [(&w.olga, OPEN), (&w.pia, FOLLOWERS)] {
        let name = &owner.name;
        check_row(
            &w,
            &mut wrong,
            "profile",
            owner,
            "GET",
            &format!("/api/v1/users/by-username/{name}"),
            None,
            OPEN,
        )
        .await;
        for tail in [
            "followers",
            "following",
            "stories",
            "posts?kind=grid",
            "posts?kind=reels",
        ] {
            check_row(
                &w,
                &mut wrong,
                tail,
                owner,
                "GET",
                &format!("/api/v1/users/{}/{tail}", owner.id),
                None,
                lists,
            )
            .await;
        }
        // Posts of every state.
        let published = w.env.post(owner, 1, 1, false).await;
        let live_story = w.env.post(owner, 4, 1, false).await;
        let expired_story = w.env.post(owner, 4, 1, true).await;
        let processing = w.env.post(owner, 1, 0, false).await;
        let removed = w.env.post(owner, 1, 2, false).await;
        let deleted = w.env.post(owner, 1, 3, false).await;
        let own_only = {
            let mut e = NOBODY;
            e[0] = 200;
            e
        };
        for (what, post, expect) in [
            ("published post", published, lists),
            ("live story", live_story, lists),
            ("expired story", expired_story, NOBODY),
            ("post still processing", processing, own_only),
            ("removed post", removed, own_only),
            ("deleted post", deleted, NOBODY),
        ] {
            check_row(
                &w,
                &mut wrong,
                what,
                owner,
                "GET",
                &format!("/api/v1/posts/{post}"),
                None,
                expect,
            )
            .await;
            // The comments follow the post, the owner's own unseen states included.
            if post == published {
                check_row(
                    &w,
                    &mut wrong,
                    "comments of a published post",
                    owner,
                    "GET",
                    &format!("/api/v1/posts/{post}/comments"),
                    None,
                    expect,
                )
                .await;
            }
        }
    }
    w.env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Writes that need to see their object: a like, a comment, a follow, a post delete, a comment
/// delete. Each probe runs on fresh objects, so an earlier probe's effect never decides a later
/// one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_need_to_see_their_object() {
    let Some(w) = world("matrix_writes").await else {
        return;
    };
    let mut wrong = Vec::new();
    for owner in [&w.olga, &w.pia] {
        let private = owner.name == "pia";
        let sees = if private { FOLLOWERS } else { OPEN };
        // A like and a comment by a viewer who can see the post succeed, otherwise 404. The owner
        // may do both on their own post.
        for (i, viewer) in VIEWERS.iter().enumerate() {
            let sid = w.sid(owner, i);
            let post = w.env.post(owner, 1, 1, false).await;
            let like = call(
                w.env.app(),
                "PUT",
                &format!("/api/v1/posts/{post}/like"),
                sid.as_deref(),
                Some(json!({"request_id": null})),
            )
            .await;
            let comment = call(
                w.env.app(),
                "POST",
                &format!("/api/v1/posts/{post}/comments"),
                sid.as_deref(),
                Some(json!({"body": "hello", "request_id": null})),
            )
            .await;
            let (want_like, want_comment) = match sees[i] {
                200 => (204, 201),
                other => (other, other),
            };
            for (what, got, want) in [
                ("like", &like, want_like),
                ("comment", &comment, want_comment),
            ] {
                if got.status != want {
                    wrong.push(format!(
                        "{what} on a post of {} as {viewer}: {} {} (expected {want})",
                        owner.name,
                        got.status,
                        got.text()
                    ));
                }
            }
        }
        // A post is deleted by its author alone; a viewer who can see it learns it is not theirs
        // (403), one who cannot learns nothing (404).
        for (i, viewer) in VIEWERS.iter().enumerate() {
            let sid = w.sid(owner, i);
            let post = w.env.post(owner, 1, 1, false).await;
            let resp = call(
                w.env.app(),
                "DELETE",
                &format!("/api/v1/posts/{post}"),
                sid.as_deref(),
                None,
            )
            .await;
            let want = match (i, sees[i]) {
                (0, _) => 204,
                (7, _) => 401,
                (_, 200) => 403,
                (_, other) => other,
            };
            if resp.status != want {
                wrong.push(format!(
                    "delete a post of {} as {viewer}: {} {} (expected {want})",
                    owner.name,
                    resp.status,
                    resp.text()
                ));
            }
        }
        // A comment is deleted by its author or the post's author; another viewer of the post is
        // refused (403), one who cannot see it gets 404.
        for (i, viewer) in VIEWERS.iter().enumerate() {
            let sid = w.sid(owner, i);
            let post = w.env.post(owner, 1, 1, false).await;
            let comment = w.env.comment(post, &w.fay).await;
            let resp = call(
                w.env.app(),
                "DELETE",
                &format!("/api/v1/comments/{comment}"),
                sid.as_deref(),
                None,
            )
            .await;
            let want = match (i, sees[i]) {
                (0, _) | (1, _) => 204,
                (7, _) => 401,
                (_, 200) => 403,
                (_, other) => other,
            };
            if resp.status != want {
                wrong.push(format!(
                    "delete fay's comment on a post of {} as {viewer}: {} {} (expected {want})",
                    owner.name,
                    resp.status,
                    resp.text()
                ));
            }
        }
    }
    w.env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A follow: idempotent for a follower, a request for a private owner, 404 when the owner and
/// the viewer are hidden from each other, and 422 for oneself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_follow_goes_through_only_where_the_target_is_not_hidden() {
    let Some(w) = world("matrix_follow").await else {
        return;
    };
    let mut wrong = Vec::new();
    for (owner, stranger_gets) in [(&w.olga, "following"), (&w.pia, "requested")] {
        for (i, viewer) in VIEWERS.iter().enumerate() {
            let sid = w.sid(owner, i);
            let resp = call(
                w.env.app(),
                "PUT",
                &format!("/api/v1/users/{}/follow", owner.id),
                sid.as_deref(),
                Some(json!({})),
            )
            .await;
            let (want, state) = match i {
                0 => (422, None),
                1 => (200, Some("following")),
                2 | 5 | 6 => (200, Some(stranger_gets)),
                3 | 4 => (404, None),
                _ => (401, None),
            };
            let got_state = resp.json()["following"].as_str().map(str::to_owned);
            if resp.status != want || got_state.as_deref() != state {
                wrong.push(format!(
                    "follow {} as {viewer}: {} {} (expected {want} {state:?})",
                    owner.name,
                    resp.status,
                    resp.text()
                ));
            }
        }
    }
    w.env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A moderator bypasses visibility only through `/mod`: a removed post is a 404 to them on the
/// ordinary route and a 200 on the moderator's, and a user who is not staff is refused there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_moderator_sees_hidden_objects_only_through_the_mod_routes() {
    let Some(w) = world("matrix_mod").await else {
        return;
    };
    let removed = w.env.post(&w.olga, 1, 2, false).await;
    let private = w.env.post(&w.pia, 1, 1, false).await;
    let app = w.env.app();
    let mut wrong = Vec::new();
    for post in [removed, private] {
        let plain = call(
            app,
            "GET",
            &format!("/api/v1/posts/{post}"),
            Some(&w.moderator.sid),
            None,
        )
        .await;
        let staff = call(
            app,
            "GET",
            &format!("/api/v1/mod/posts/{post}"),
            Some(&w.moderator.sid),
            None,
        )
        .await;
        let user = call(
            app,
            "GET",
            &format!("/api/v1/mod/posts/{post}"),
            Some(&w.sam.sid),
            None,
        )
        .await;
        let out = call(app, "GET", &format!("/api/v1/mod/posts/{post}"), None, None).await;
        for (what, got, want) in [
            ("the ordinary route as a moderator", &plain, 404),
            ("the moderator route as a moderator", &staff, 200),
            ("the moderator route as a user", &user, 403),
            ("the moderator route signed out", &out, 401),
        ] {
            if got.status != want {
                wrong.push(format!(
                    "{what}, post {post}: {} {} (expected {want})",
                    got.status,
                    got.text()
                ));
            }
        }
    }
    // The moderator lists no hidden user's followers either.
    let lists = call(
        app,
        "GET",
        &format!("/api/v1/users/{}/followers", w.pia.id),
        Some(&w.moderator.sid),
        None,
    )
    .await;
    if lists.status != 404 {
        wrong.push(format!(
            "a private user's followers as a moderator: {}",
            lists.status
        ));
    }
    let _ = &w.mina;
    w.env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Opening a conversation across a block, from either side. The blocker asking for the user they
/// blocked and the blocked asking for the blocker are each answered as for a user who does not
/// exist (404, the same body), whether the conversation is direct or a group, and leave no row;
/// the same request between two users with no block is created.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blocked_user_and_the_blocker_cannot_open_a_conversation_with_each_other() {
    let Some(env) = Env::new("matrix_block_create").await else {
        return;
    };
    let app = env.app();
    let blocker = person(app, "blocker").await;
    let blocked = person(app, "blocked").await;
    let friend = person(app, "friend").await;
    for p in [&blocker, &blocked, &friend] {
        env.age_account(p).await;
    }
    env.block(&blocker, &blocked).await;
    let nobody = env.next_id();
    let mut group = 0u8;
    let mut create = |sid: String, dev: i64, members: Vec<i64>, direct: bool| {
        group += 1;
        let body = json!({
            "device_id": dev.to_string(),
            "member_user_ids": members.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "group_id": b64(&[group; 16]),
            "is_direct": direct,
        });
        async move { call(app, "POST", "/api/v1/conversations", Some(&sid), Some(body)).await }
    };
    let blocker_dev = device(app, &blocker, "blocker phone").await;
    let blocked_dev = device(app, &blocked, "blocked phone").await;
    let mut wrong = Vec::new();
    for direct in [true, false] {
        let kind = if direct { "direct" } else { "group" };
        let missing = create(
            blocker_dev.sid.clone(),
            blocker_dev.id,
            vec![nobody],
            direct,
        )
        .await;
        if missing.status != 404 {
            wrong.push(format!(
                "{kind}: an unknown user answers {}",
                missing.status
            ));
        }
        for (who, dev, target) in [
            ("the blocker", &blocker_dev, blocked.id),
            ("the blocked user", &blocked_dev, blocker.id),
        ] {
            let got = create(dev.sid.clone(), dev.id, vec![target], direct).await;
            if (got.status, &got.bytes) != (missing.status, &missing.bytes) {
                wrong.push(format!(
                    "{kind}, {who}: {} {} (an unknown user: {} {})",
                    got.status,
                    got.text(),
                    missing.status,
                    missing.text()
                ));
            }
        }
    }
    // A group naming a blocked member beside a friend is refused whole.
    let mixed = create(
        blocker_dev.sid.clone(),
        blocker_dev.id,
        vec![friend.id, blocked.id],
        false,
    )
    .await;
    if mixed.status != 404 {
        wrong.push(format!("a group naming a blocked member: {}", mixed.status));
    }
    assert_eq!(
        env.scalar("SELECT count(*) FROM conversations").await,
        0,
        "a refused conversation leaves no row"
    );
    // The control: the same request with no block between them goes through.
    let control = create(
        blocker_dev.sid.clone(),
        blocker_dev.id,
        vec![friend.id],
        true,
    )
    .await;
    if control.status != 201 {
        wrong.push(format!(
            "the control answers {}: {}",
            control.status,
            control.text()
        ));
    }
    env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A conversation is read by its requested and accepted members and nobody else, and a device
/// is used only by its owner: a member who left or declined, a stranger and the owner of
/// another device are all answered as if it did not exist.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conversations_and_devices_belong_to_their_members_and_owners() {
    let Some(env) = Env::new("matrix_chat").await else {
        return;
    };
    let app = env.app();
    let ada = person(app, "ada").await;
    let bea = person(app, "bea").await;
    let cy = person(app, "cyd").await;
    let dee = person(app, "dee").await;
    let eve = person(app, "eve").await;
    let fio = person(app, "fio").await;
    let ada_dev = device(app, &ada, "ada phone").await;
    let bea_dev = device(app, &bea, "bea phone").await;
    let conversation = env.next_id();
    // Ada accepted, Bea requested, Cyd left, Dee declined; Eve is not in it.
    env.exec(&format!(
        "INSERT INTO conversations (id, group_id, is_direct, admin_user_id, created_by) \
         VALUES ({conversation}, '\\x{}', false, {}, {}); \
         INSERT INTO conversation_members (conversation_id, user_id, state) VALUES \
           ({conversation}, {}, 1), ({conversation}, {}, 0), ({conversation}, {}, 2), ({conversation}, {}, 3); \
         INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) VALUES \
           ({conversation}, {}, 1), ({conversation}, {}, 1)",
        "ab".repeat(16),
        ada.id,
        ada.id,
        ada.id,
        bea.id,
        cy.id,
        dee.id,
        ada_dev.id,
        bea_dev.id
    ))
    .await;
    let actors: [(&str, Option<&str>, u16); 6] = [
        ("accepted member", Some(&ada.sid), 200),
        ("requested member", Some(&bea.sid), 200),
        ("member who left", Some(&cy.sid), 404),
        ("member who declined", Some(&dee.sid), 404),
        ("stranger", Some(&eve.sid), 404),
        ("signed out", None, 401),
    ];
    let wrong = std::cell::RefCell::new(Vec::<String>::new());
    let expect = |what: String, got: &Resp, want: u16| {
        if got.status != want {
            wrong.borrow_mut().push(format!(
                "{what}: {} {} (expected {want})",
                got.status,
                got.text()
            ));
        }
    };
    for (who, sid, want) in actors {
        let got = call(
            app,
            "GET",
            &format!("/api/v1/conversations/{conversation}"),
            sid,
            None,
        )
        .await;
        expect(format!("the conversation as the {who}"), &got, want);
        // The history is read with a device of the caller's own that is in the conversation.
        let own = match who {
            "accepted member" => ada_dev.id,
            "requested member" => bea_dev.id,
            _ => 1,
        };
        let got = call(
            app,
            "GET",
            &format!("/api/v1/conversations/{conversation}/messages?device_id={own}&after_seq=0"),
            sid,
            None,
        )
        .await;
        expect(format!("the messages as the {who}"), &got, want);
        let got = call(
            app,
            "POST",
            &format!("/api/v1/conversations/{conversation}/ack"),
            sid,
            Some(json!({"device_id": own.to_string(), "seq": 0})),
        )
        .await;
        let want_ack = if want == 200 { 204 } else { want };
        expect(format!("an ack as the {who}"), &got, want_ack);
        let got = call(
            app,
            "POST",
            &format!("/api/v1/conversations/{conversation}/members"),
            sid,
            Some(json!({"device_id": own.to_string(), "user_ids": [fio.id.to_string()]})),
        )
        .await;
        if want != 200 {
            expect(format!("adding a member as the {who}"), &got, want);
        } else if who == "requested member" {
            // A requested member cannot commit, so cannot add (DESIGN 4.10.8, THREAT-MODEL 6).
            if got.status == 204 {
                wrong
                    .borrow_mut()
                    .push("a requested member added a member".to_owned());
            }
        }
    }
    // A member using another member's device is answered as for a device that does not exist.
    let got = call(
        app,
        "GET",
        &format!(
            "/api/v1/conversations/{conversation}/messages?device_id={}&after_seq=0",
            bea_dev.id
        ),
        Some(&ada.sid),
        None,
    )
    .await;
    expect(
        "the messages through another member's device".to_owned(),
        &got,
        404,
    );
    let got = call(
        app,
        "POST",
        &format!("/api/v1/conversations/{conversation}/ack"),
        Some(&ada.sid),
        Some(json!({"device_id": bea_dev.id.to_string(), "seq": 0})),
    )
    .await;
    expect(
        "an ack through another member's device".to_owned(),
        &got,
        404,
    );
    // A device's own routes belong to its owner.
    for (what, tail) in [
        ("welcomes", "welcomes"),
        ("pending adds", "pending-adds"),
        ("key package count", "key-packages/count"),
        ("history", "history"),
    ] {
        for (who, sid, owns) in [
            ("its owner", Some(&ada.sid), true),
            ("another user", Some(&bea.sid), false),
            ("a stranger", Some(&eve.sid), false),
        ] {
            let got = call(
                app,
                "GET",
                &format!("/api/v1/devices/{}/{tail}", ada_dev.id),
                sid.map(String::as_str),
                None,
            )
            .await;
            if owns {
                if got.status == 404 && what != "history" {
                    wrong
                        .borrow_mut()
                        .push(format!("{what} of a device as {who}: {}", got.status));
                }
            } else {
                expect(format!("{what} of a device as {who}"), &got, 404);
            }
        }
    }
    let got = call(
        app,
        "DELETE",
        &format!("/api/v1/me/devices/{}", ada_dev.id),
        Some(&bea.sid),
        None,
    )
    .await;
    expect("revoking another user's device".to_owned(), &got, 404);
    let got = call(
        app,
        "PUT",
        &format!("/api/v1/devices/{}/certificate", ada_dev.id),
        Some(&bea.sid),
        Some(json!({"identity_seq": 1, "issued_at_ms": now_ms(), "expires_at_ms": now_ms() + DAY_MS, "certificate": b64(&[0u8; 64])})),
    )
    .await;
    expect("certifying another user's device".to_owned(), &got, 404);
    let got = call(
        app,
        "POST",
        &format!("/api/v1/devices/{}/key-packages", ada_dev.id),
        Some(&bea.sid),
        Some(json!({"key_packages": [], "last_resort": b64(&[1u8])})),
    )
    .await;
    if got.status == 204 || got.status == 200 {
        wrong.borrow_mut().push(format!(
            "stocking another user's device answered {}",
            got.status
        ));
    }
    // The leave of a member who is in it works once; the others answer 404.
    let got = call(
        app,
        "POST",
        &format!("/api/v1/conversations/{conversation}/leave"),
        Some(&eve.sid),
        Some(json!({})),
    )
    .await;
    expect("leaving as a stranger".to_owned(), &got, 404);
    let got = call(
        app,
        "POST",
        &format!("/api/v1/conversations/{conversation}/accept"),
        Some(&eve.sid),
        Some(json!({})),
    )
    .await;
    expect("accepting as a stranger".to_owned(), &got, 404);
    let got = call(
        app,
        "POST",
        &format!("/api/v1/conversations/{conversation}/decline"),
        Some(&cy.sid),
        Some(json!({})),
    )
    .await;
    expect("declining as a member who left".to_owned(), &got, 404);
    let got = call(
        app,
        "POST",
        &format!(
            "/api/v1/conversations/{conversation}/members/{}/remove",
            bea.id
        ),
        Some(&bea.sid),
        Some(json!({})),
    )
    .await;
    // Only the admin removes: a requested member who is not the admin is refused or told nothing.
    if got.status == 204 {
        wrong
            .borrow_mut()
            .push("a member who is not the admin removed a member".to_owned());
    }
    env.finish().await;
    let wrong = wrong.into_inner();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// The WebSocket rows: DESIGN 4.5.1, THREAT-MODEL section 6 (WebSocket connection, Ack).

use futures_util::SinkExt;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const SHORT: Duration = Duration::from_millis(800);

/// The upgrade and the first frame, by caller: the upgrade needs a live session and the
/// application's own Origin, and the hello may name only the caller's own certified device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_socket_upgrade_and_hello_by_caller_and_device() {
    let Some(env) = Env::new("matrix_ws_connect").await else {
        return;
    };
    let app = env.app();
    let ada = person(app, "ada").await;
    let bea = person(app, "bea").await;
    let ada_dev = device(app, &ada, "ada phone").await;
    let bea_dev = device(app, &bea, "bea phone").await;
    let suspended = person(app, "sue").await;
    let pending = person(app, "dan").await;
    env.exec(&format!(
        "UPDATE users SET state = 1 WHERE id = {0}; UPDATE sessions SET ended_at = now() WHERE user_id = {0}",
        suspended.id
    ))
    .await;
    env.exec(&format!(
        "UPDATE users SET state = 2, deletion_due_at = now() + interval '14 days' WHERE id = {0}; \
         UPDATE sessions SET ended_at = now() WHERE user_id = {0}",
        pending.id
    ))
    .await;
    let pending_sid = login(app, "dan").await;
    // A device registered and never certified, and one that is revoked.
    let pair = sn_mls::generate_signature_keypair().unwrap();
    let public = sn_mls::signature_public_key(&pair).unwrap();
    let uncertified = call(
        app,
        "POST",
        "/api/v1/devices",
        Some(&ada.sid),
        Some(json!({"name": "pending", "signature_key": b64(&public)})),
    )
    .await;
    assert_eq!(uncertified.status, 201, "{}", uncertified.text());
    let uncertified: i64 = uncertified.json()["id"].as_str().unwrap().parse().unwrap();
    let revoked = device(app, &ada, "to revoke").await;
    let gone = call(
        app,
        "DELETE",
        &format!("/api/v1/me/devices/{}", revoked.id),
        Some(&revoked.sid),
        None,
    )
    .await;
    assert_eq!(gone.status, 204, "{}", gone.text());
    let server = serve(app).await;

    // The upgrade itself.
    let mut wrong = Vec::new();
    for (what, sid, origin, want) in [
        ("signed out", None, Some(ORIGIN), 401),
        (
            "a suspended user",
            Some(suspended.sid.as_str()),
            Some(ORIGIN),
            401,
        ),
        (
            "a user pending deletion",
            Some(pending_sid.as_str()),
            Some(ORIGIN),
            403,
        ),
        (
            "a foreign Origin",
            Some(ada.sid.as_str()),
            Some(FOREIGN),
            403,
        ),
        (
            "a lookalike Origin",
            Some(ada.sid.as_str()),
            Some("https://app.test.evil.test"),
            403,
        ),
        ("no Origin", Some(ada.sid.as_str()), None, 403),
    ] {
        match server.open(sid, origin).await {
            Err(status) if status == want => {}
            Err(status) => wrong.push(format!("upgrade as {what}: {status} (expected {want})")),
            Ok(_) => wrong.push(format!("upgrade as {what} succeeded (expected {want})")),
        }
    }
    // The hello: a session with no device, the caller's own device, and the devices that are not.
    for (what, device, want) in [
        ("no device", None, None),
        ("own certified device", Some(ada_dev.id), None),
        ("another user's device", Some(bea_dev.id), Some(4003)),
        (
            "a device that does not exist",
            Some(987_654_321),
            Some(4003),
        ),
        ("an uncertified device", Some(uncertified), Some(4003)),
        ("a revoked device", Some(revoked.id), Some(4003)),
    ] {
        let mut ws = server.connect(&ada.sid, device).await;
        match want {
            None => {
                let ok = next_json(&mut ws, Duration::from_secs(10)).await;
                if !matches!(&ok, Ok(Some(v)) if v["t"] == "ready") {
                    wrong.push(format!("hello with {what}: {ok:?} (expected ready)"));
                }
            }
            Some(code) => {
                let got = closed(&mut ws).await;
                if got != code {
                    wrong.push(format!("hello with {what}: closed {got} (expected {code})"));
                }
            }
        }
    }
    server.stop();
    env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A conversation of Ada and Bea written to the tables, three messages deep, each with a device
/// in it, and Eve outside.
struct Chat {
    id: i64,
    ada_dev: Device,
    bea_dev: Device,
}

async fn chat_of(env: &Env, ada: &Person, bea: &Person) -> Chat {
    let app = env.app();
    let ada_dev = device(app, ada, "ada phone").await;
    let bea_dev = device(app, bea, "bea phone").await;
    let id = env.next_id();
    env.exec(&format!(
        "INSERT INTO conversations (id, group_id, is_direct, direct_key, created_by, next_seq) \
         VALUES ({id}, '\\x{}', true, '\\x{}', {}, 4); \
         INSERT INTO conversation_members (conversation_id, user_id, state) \
         VALUES ({id}, {}, 1), ({id}, {}, 1); \
         INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
         VALUES ({id}, {}, 1), ({id}, {}, 1)",
        "ab".repeat(16),
        "cd".repeat(16),
        ada.id,
        ada.id,
        bea.id,
        ada_dev.id,
        bea_dev.id
    ))
    .await;
    Chat {
        id,
        ada_dev,
        bea_dev,
    }
}

async fn acked(env: &Env, chat: &Chat, device: &Device) -> i64 {
    env.scalar(&format!(
        "SELECT acked_seq FROM conversation_devices WHERE conversation_id = {} AND device_id = {}",
        chat.id, device.id
    ))
    .await
}

/// The client frames after the hello: `ack` counts for the connection's own device and its own
/// conversation only, `typing` reaches the other members only from a member's own device, and a
/// frame the hub cannot read closes the socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_socket_frames_count_for_the_connections_own_device_and_conversation_only() {
    let Some(env) = Env::new("matrix_ws_frames").await else {
        return;
    };
    let app = env.app();
    let ada = person(app, "ada").await;
    let bea = person(app, "bea").await;
    let eve = person(app, "eve").await;
    let chat = chat_of(&env, &ada, &bea).await;
    let eve_dev = device(app, &eve, "eve phone").await;
    // A second device of Ada's, in the conversation too, that the connection below is not.
    let ada_other = device(app, &ada, "ada tablet").await;
    env.exec(&format!(
        "INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
         VALUES ({}, {}, 1)",
        chat.id, ada_other.id
    ))
    .await;
    let server = serve(app).await;
    let mut wrong = Vec::new();

    // An ack of the connection's own device in its own conversation moves the ack point.
    let mut ada_ws = server
        .connect(&ada_dev_sid(&chat), Some(chat.ada_dev.id))
        .await;
    ready(&mut ada_ws).await;
    frame(
        &mut ada_ws,
        json!({"t": "ack", "conversation_id": chat.id.to_string(),
            "device_id": chat.ada_dev.id.to_string(), "seq": 2}),
    )
    .await;
    tokio::time::sleep(SHORT).await;
    if acked(&env, &chat, &chat.ada_dev).await != 2 {
        wrong.push("an ack of the connection's own device did not count".to_owned());
    }
    // An ack that names another device is ignored, and so is one for a device of another user.
    frame(
        &mut ada_ws,
        json!({"t": "ack", "conversation_id": chat.id.to_string(),
            "device_id": chat.bea_dev.id.to_string(), "seq": 3}),
    )
    .await;
    tokio::time::sleep(SHORT).await;
    if acked(&env, &chat, &chat.bea_dev).await != 0 {
        wrong.push("an ack naming another user's device moved its ack point".to_owned());
    }
    // Nor does an ack naming another device of the same user, which is in the conversation.
    frame(
        &mut ada_ws,
        json!({"t": "ack", "conversation_id": chat.id.to_string(),
            "device_id": ada_other.id.to_string(), "seq": 3}),
    )
    .await;
    tokio::time::sleep(SHORT).await;
    if acked(&env, &chat, &ada_other).await != 0 {
        wrong.push("an ack naming another device of the same user moved its ack point".to_owned());
    }
    // A stranger's connection acking the conversation with its own device changes nothing.
    let mut eve_ws = server.connect(&eve_dev.sid, Some(eve_dev.id)).await;
    ready(&mut eve_ws).await;
    for device in [eve_dev.id, chat.ada_dev.id, chat.bea_dev.id] {
        frame(
            &mut eve_ws,
            json!({"t": "ack", "conversation_id": chat.id.to_string(),
                "device_id": device.to_string(), "seq": 3}),
        )
        .await;
    }
    tokio::time::sleep(SHORT).await;
    if acked(&env, &chat, &chat.bea_dev).await != 0 || acked(&env, &chat, &chat.ada_dev).await != 2
    {
        wrong.push("a stranger's ack moved an ack point".to_owned());
    }

    // Typing: a member's own device is relayed to the other member.
    let mut bea_ws = server
        .connect(&chat.bea_dev.sid, Some(chat.bea_dev.id))
        .await;
    ready(&mut bea_ws).await;
    frame(
        &mut ada_ws,
        json!({"t": "typing", "conversation_id": chat.id.to_string(),
            "device_id": chat.ada_dev.id.to_string()}),
    )
    .await;
    if !sees(&mut bea_ws, "typing", Duration::from_secs(5)).await {
        wrong.push("a member's typing did not reach the other member".to_owned());
    }
    // A typing frame naming a device that is not the connection's own is not relayed.
    frame(
        &mut ada_ws,
        json!({"t": "typing", "conversation_id": chat.id.to_string(),
            "device_id": chat.bea_dev.id.to_string()}),
    )
    .await;
    if sees(&mut bea_ws, "typing", SHORT).await {
        wrong.push("a typing frame naming another device was relayed".to_owned());
    }
    // Nor one naming another device of the same user.
    frame(
        &mut ada_ws,
        json!({"t": "typing", "conversation_id": chat.id.to_string(),
            "device_id": ada_other.id.to_string()}),
    )
    .await;
    if sees(&mut bea_ws, "typing", SHORT).await {
        wrong.push("a typing frame naming another device of the same user was relayed".to_owned());
    }
    // A stranger's typing, with their own device or a member's, is not relayed.
    for device in [eve_dev.id, chat.ada_dev.id] {
        frame(
            &mut eve_ws,
            json!({"t": "typing", "conversation_id": chat.id.to_string(),
                "device_id": device.to_string()}),
        )
        .await;
    }
    if sees(&mut bea_ws, "typing", SHORT).await {
        wrong.push("a stranger's typing was relayed to a member".to_owned());
    }
    // A member who left is not heard either.
    env.exec(&format!(
        "UPDATE conversation_members SET state = 2 WHERE conversation_id = {} AND user_id = {}",
        chat.id, ada.id
    ))
    .await;
    frame(
        &mut ada_ws,
        json!({"t": "typing", "conversation_id": chat.id.to_string(),
            "device_id": chat.ada_dev.id.to_string()}),
    )
    .await;
    if sees(&mut bea_ws, "typing", SHORT).await {
        wrong.push("typing of a member who left was relayed".to_owned());
    }
    // Frames that are only allowed to be ignored keep the socket open.
    frame(&mut eve_ws, json!({"t": "pong"})).await;
    frame(&mut eve_ws, json!({"t": "hello", "device_id": null})).await;
    if let Ok(Some(v)) = next_json(&mut eve_ws, SHORT).await {
        wrong.push(format!("a pong or a repeated hello was answered: {v}"));
    }
    server.stop();
    env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn ada_dev_sid(chat: &Chat) -> String {
    chat.ada_dev.sid.clone()
}

/// A frame the hub cannot read closes the socket with the code of DESIGN 4.5.1: a first frame
/// that is not a hello, a binary frame, an unknown frame, malformed JSON (1003), and a frame over
/// 16 KiB (1009).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_socket_refuses_frames_it_cannot_read() {
    let Some(env) = Env::new("matrix_ws_garbage").await else {
        return;
    };
    let app = env.app();
    let ada = person(app, "ada").await;
    let server = serve(app).await;
    let mut wrong = Vec::new();
    let first_not_hello = {
        let mut ws = server.open(Some(&ada.sid), Some(ORIGIN)).await.unwrap();
        frame(&mut ws, json!({"t": "pong"})).await;
        closed(&mut ws).await
    };
    if first_not_hello != 1003 {
        wrong.push(format!(
            "a first frame that is not a hello: closed {first_not_hello} (expected 1003)"
        ));
    }
    type Make = fn() -> Message;
    let cases: [(&str, Make, u16); 4] = [
        ("a binary frame", || Message::binary(vec![1u8, 2, 3]), 1003),
        (
            "an unknown frame",
            || Message::text(r#"{"t":"nope"}"#),
            1003,
        ),
        ("malformed JSON", || Message::text("{not json"), 1003),
        (
            "a frame over 16 KiB",
            || Message::text("x".repeat(17 * 1024)),
            1009,
        ),
    ];
    for (what, make, want) in cases {
        let mut ws = server.connect(&ada.sid, None).await;
        ready(&mut ws).await;
        ws.send(make()).await.unwrap();
        let got = closed(&mut ws).await;
        if got != want {
            wrong.push(format!("{what}: closed {got} (expected {want})"));
        }
    }
    server.stop();
    env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A socket ends with its session: signing out closes it with 4002.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ending_the_session_closes_its_socket() {
    let Some(env) = Env::new("matrix_ws_session").await else {
        return;
    };
    let app = env.app();
    let ada = person(app, "ada").await;
    let server = serve(app).await;
    let mut ws = server.connect(&ada.sid, None).await;
    ready(&mut ws).await;
    let out = call(
        app,
        "POST",
        "/api/v1/auth/logout",
        Some(&ada.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(out.status, 204, "{}", out.text());
    assert_eq!(closed(&mut ws).await, 4002);
    server.stop();
    env.finish().await;
}

/// A user who hides their activity is not announced: Bea hears a presence frame when Ada, an
/// adult with the default settings, connects, and none when the minor Kit does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_minor_is_never_announced_online() {
    let Some(env) = Env::new("matrix_ws_presence").await else {
        return;
    };
    let app = env.app();
    let ada = person(app, "ada").await;
    let kit = person_born(app, "kit", &minor_month()).await;
    let bea = person(app, "bea").await;
    for (member, other) in [(&ada, &bea), (&kit, &bea)] {
        let id = env.next_id();
        env.exec(&format!(
            "INSERT INTO conversations (id, group_id, is_direct, direct_key, created_by) \
             VALUES ({id}, '\\x{:032x}{:032x}', true, '\\x{:032x}{:032x}', {}); \
             INSERT INTO conversation_members (conversation_id, user_id, state) \
             VALUES ({id}, {}, 1), ({id}, {}, 1)",
            id, id, id, id, member.id, member.id, other.id
        ))
        .await;
    }
    let server = serve(app).await;
    let mut bea_ws = server.connect(&bea.sid, None).await;
    ready(&mut bea_ws).await;
    let mut kit_ws = server.connect(&kit.sid, None).await;
    ready(&mut kit_ws).await;
    assert!(
        !sees(&mut bea_ws, "presence", Duration::from_secs(2)).await,
        "a minor who hides their activity was announced online"
    );
    let mut ada_ws = server.connect(&ada.sid, None).await;
    ready(&mut ada_ws).await;
    assert!(
        sees(&mut bea_ws, "presence", Duration::from_secs(5)).await,
        "an adult with the default settings was not announced, so the probe sees nothing"
    );
    server.stop();
    env.finish().await;
}

/// The counter stream drops the ids of posts the viewer cannot see at connect (DESIGN 4.5.2): a
/// like on a visible post is reported to the viewer, a like on a hidden one never is. The stream
/// is read from a socket, as a browser reads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_counter_stream_reports_only_posts_the_viewer_can_see() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Some(env) = Env::new("matrix_sse").await else {
        return;
    };
    let app = env.app();
    let olga = person(app, "olga").await;
    let pia = person(app, "pia").await;
    let sam = person(app, "sam").await;
    env.make_private(&pia).await;
    let visible = env.post(&olga, 1, 1, false).await;
    let hidden = env.post(&pia, 1, 1, false).await;
    let server = serve(app).await;
    let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let request = format!(
        "GET /api/v1/stream/counters?post_ids={visible},{hidden} HTTP/1.1\r\nHost: app.test\r\n\
         Cookie: sid={}\r\n\r\n",
        sam.sid
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    // Both owners like their own posts, so both counts change.
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (who, post) in [(&olga, visible), (&pia, hidden)] {
        let liked = call(
            app,
            "PUT",
            &format!("/api/v1/posts/{post}/like"),
            Some(&who.sid),
            Some(json!({"request_id": null})),
        )
        .await;
        assert_eq!(liked.status, 204, "{}", liked.text());
    }
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut buf = [0u8; 4096];
    while tokio::time::Instant::now() < deadline {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, stream.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => seen.extend_from_slice(&buf[..n]),
            _ => break,
        }
        if String::from_utf8_lossy(&seen).contains(&format!("\"post_id\":\"{visible}\"")) {
            // Give a leak of the hidden post one more tick to show.
            tokio::time::sleep(Duration::from_secs(3)).await;
            if let Ok(Ok(n)) =
                tokio::time::timeout(Duration::from_millis(200), stream.read(&mut buf)).await
            {
                seen.extend_from_slice(&buf[..n]);
            }
            break;
        }
    }
    let text = String::from_utf8_lossy(&seen).into_owned();
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(
        text.contains(&format!("\"post_id\":\"{visible}\"")),
        "the stream reported no count of the visible post: {text}"
    );
    assert!(
        !text.contains(&hidden.to_string()),
        "the stream reported a post the viewer cannot see: {text}"
    );
    server.stop();
    env.finish().await;
}

/// Lists leave out the users and the comments of users hidden from the viewer, in either
/// direction of a block (THREAT-MODEL section 6: comment, follow; DESIGN 4.4.3 graph rules).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lists_leave_out_whoever_is_hidden_from_the_viewer() {
    let Some(env) = Env::new("matrix_lists").await else {
        return;
    };
    let app = env.app();
    let olga = person(app, "olga").await;
    let sam = person(app, "sam").await;
    let zed = person(app, "zed").await;
    let yan = person(app, "yan").await;
    let fay = person(app, "fay").await;
    // Sam blocks Zed, and Yan blocks Sam: both are hidden from Sam. Fay is not.
    env.block(&sam, &zed).await;
    env.block(&yan, &sam).await;
    for who in [&zed, &yan, &fay] {
        env.follow(who, &olga).await;
        env.follow(&olga, who).await;
    }
    let post = env.post(&olga, 1, 1, false).await;
    for who in [&zed, &yan, &fay] {
        env.comment(post, who).await;
    }
    let ids = |resp: &Resp| -> Vec<String> {
        resp.json()["items"]
            .as_array()
            .unwrap_or(&Vec::new())
            .iter()
            .map(|item| {
                item["user"]["username"]
                    .as_str()
                    .or_else(|| item["author"]["username"].as_str())
                    .or_else(|| item["username"].as_str())
                    .unwrap_or("?")
                    .to_owned()
            })
            .collect()
    };
    let mut wrong = Vec::new();
    for tail in ["followers", "following"] {
        let resp = call(
            app,
            "GET",
            &format!("/api/v1/users/{}/{tail}", olga.id),
            Some(&sam.sid),
            None,
        )
        .await;
        assert_eq!(resp.status, 200, "{}", resp.text());
        let names = ids(&resp);
        if names.iter().any(|n| n == "zed" || n == "yan") || !names.iter().any(|n| n == "fay") {
            wrong.push(format!("{tail} of olga as sam: {names:?}"));
        }
    }
    let resp = call(
        app,
        "GET",
        &format!("/api/v1/posts/{post}/comments"),
        Some(&sam.sid),
        None,
    )
    .await;
    let authors = ids(&resp);
    if authors.iter().any(|n| n == "zed" || n == "yan") || !authors.iter().any(|n| n == "fay") {
        wrong.push(format!("comments as sam: {authors:?}"));
    }
    for name in ["zed", "yan"] {
        let found = call(
            app,
            "GET",
            &format!("/api/v1/search/users?q={name}"),
            Some(&sam.sid),
            None,
        )
        .await;
        if found.status != 200 || !found.json().as_array().is_some_and(Vec::is_empty) {
            wrong.push(format!("search for {name} as sam: {}", found.text()));
        }
        let profile = call(
            app,
            "GET",
            &format!("/api/v1/users/by-username/{name}"),
            Some(&sam.sid),
            None,
        )
        .await;
        if profile.status != 404 {
            wrong.push(format!("profile of {name} as sam: {}", profile.status));
        }
    }
    let found = call(
        app,
        "GET",
        "/api/v1/search/users?q=fay",
        Some(&sam.sid),
        None,
    )
    .await;
    if found.json().as_array().is_none_or(Vec::is_empty) {
        wrong.push(format!(
            "search for fay as sam finds nobody: {}",
            found.text()
        ));
    }
    env.finish().await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `ghost_device_refused` on the server side (THREAT-MODEL section 9, with the client half in
/// sn-mls): a device row the operator inserted with no certificate or a bad one, or one
/// certified by an identity key that is not its user's, is not offered in the user's device
/// directory, hands out none of its key packages, and cannot open a socket as a device.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ghost_device_refused() {
    let Some(env) = Env::new("matrix_ghost").await else {
        return;
    };
    let app = env.app();
    let ada = person(app, "ada").await;
    let bea = person(app, "bea").await;
    let mallory = person(app, "mallory").await;
    env.exec("UPDATE users SET created_at = now() - interval '3 days'")
        .await;
    env.follow(&ada, &bea).await;
    env.follow(&bea, &ada).await;
    let real = device(app, &bea, "real phone").await;
    stock(app, &bea, &real).await;
    let issued = now_ms();
    let expires = issued + DAY_MS;
    // Three ghosts: no certificate, a certificate of zeros, a certificate of another identity.
    let mut ghosts = Vec::new();
    for (n, kind) in ["none", "zeros", "foreign"].into_iter().enumerate() {
        let id = env.next_id();
        let pair = sn_mls::generate_signature_keypair().unwrap();
        let public = sn_mls::signature_public_key(&pair).unwrap();
        let certificate: Option<Vec<u8>> = match kind {
            "none" => None,
            "zeros" => Some(vec![0u8; 64]),
            _ => Some(
                sn_mls::sign_device_certificate(
                    &mallory.seed,
                    &bea.id.to_string(),
                    &id.to_string(),
                    &public,
                    issued,
                    expires,
                )
                .unwrap(),
            ),
        };
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let (cert_sql, certified) = match &certificate {
            Some(c) => (format!("'\\x{}'", hex(c)), "now()"),
            None => ("NULL".to_owned(), "NULL"),
        };
        env.exec(&format!(
            "INSERT INTO devices (id, user_id, name, signature_key, certificate, identity_seq, \
               issued_at_ms, expires_at_ms, certified_at) \
             VALUES ({id}, {}, 'ghost {n}', '\\x{}', {cert_sql}, 1, {issued}, {expires}, {certified}); \
             INSERT INTO key_packages (id, device_id, key_package, last_resort) \
             VALUES ({}, {id}, '\\x{}', true)",
            bea.id,
            hex(&public),
            env.next_id(),
            hex(&[0xEE; 40])
        ))
        .await;
        ghosts.push(id);
    }
    // The directory lists the real device and no ghost.
    let dir = call(
        app,
        "GET",
        &format!("/api/v1/users/{}/devices", bea.id),
        Some(&ada.sid),
        None,
    )
    .await;
    assert_eq!(dir.status, 200, "{}", dir.text());
    let listed = dir.text();
    assert!(
        listed.contains(&real.id.to_string()),
        "the real device is missing: {listed}"
    );
    for ghost in &ghosts {
        assert!(
            !listed.contains(&ghost.to_string()),
            "a ghost is listed: {listed}"
        );
    }
    // A claim hands out the real device's package and no ghost's.
    let claim = call(
        app,
        "POST",
        &format!("/api/v1/users/{}/key-packages/claim", bea.id),
        Some(&ada.sid),
        Some(json!({})),
    )
    .await;
    assert_eq!(claim.status, 200, "{}", claim.text());
    let claimed = claim.text();
    for ghost in &ghosts {
        assert!(
            !claimed.contains(&ghost.to_string()),
            "a ghost's package was handed out: {claimed}"
        );
    }
    // None of them opens a socket as a device.
    let server = serve(app).await;
    for ghost in &ghosts {
        let mut ws = server.connect(&bea.sid, Some(*ghost)).await;
        assert_eq!(closed(&mut ws).await, 4003, "ghost {ghost}");
    }
    server.stop();
    env.finish().await;
}
