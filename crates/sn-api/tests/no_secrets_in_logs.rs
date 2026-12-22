#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "integration tests fail loudly"
)]

//! `no_secrets_in_logs` (THREAT-MODEL section 9): the logs of the integration suite hold no
//! session token, password, recovery code, recovery key, identity seed, MLS body or report
//! plaintext. Every event of the process at TRACE, sqlx's included, is captured while a user
//! signs up, signs in, fails to, rotates a session, changes the password, recovers the account,
//! registers and certifies a device, stocks its key packages, sends a chat message, reports a
//! message and meets a server error; the text is then searched for every secret each step
//! handled, in the forms a log line could carry it: as written, as base64 and as a list of byte
//! values. The secrets the server itself holds count too: the password hash (the PHC string) as
//! it was stored after the sign up, the password change and the recovery, the hashes of the
//! recovery codes, and the private halves a device keeps (its signature seed and its saved MLS
//! state with the private keys of its key packages), which no request may carry at all.
//!
//! This file holds one test because the subscriber is the process's, installed once.

mod common;
mod hard;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::*;
use hard::*;
use serde_json::json;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

/// The forms a byte string can take in a log line: as base64 of any alignment is not searched
/// (a fragment of it would be), so the whole encoding, the hex and the list of values are.
fn forms(bytes: &[u8]) -> Vec<String> {
    let list = bytes
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    vec![b64(bytes), hex, format!("[{list}]")]
}

/// The secrets a database row holds for `name`: the stored PHC string of the password, and each
/// recovery code hash in the forms a log line could carry it.
async fn stored_secrets(env: &Env, name: &str) -> Vec<String> {
    let phc: String = sqlx::query_scalar(
        "SELECT phc FROM password_credentials p JOIN users u ON u.id = p.user_id \
         WHERE u.username = $1",
    )
    .bind(name)
    .fetch_one(&env.db.owner)
    .await
    .unwrap();
    assert!(phc.starts_with("$argon2"), "a PHC string: {phc}");
    let hashes: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT code_hash FROM recovery_codes c JOIN users u ON u.id = c.user_id \
         WHERE u.username = $1",
    )
    .bind(name)
    .fetch_all(&env.db.owner)
    .await
    .unwrap();
    let mut out = vec![phc];
    out.extend(hashes.iter().flat_map(|h| forms(h)));
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_secrets_in_logs() {
    // Installed before the database and the server are built, so their logs count.
    let logs = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(logs.clone())
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();

    let Some(env) = Env::new("no_secrets").await else {
        return;
    };
    let app = env.app();
    let mut secrets: Vec<String> = Vec::new();
    let password = "PW-MARKER-8f3a2c-secret-one";
    let new_password = "PW-MARKER-51be90-secret-two";
    let wrong_password = "WRONG-MARKER-77d1e0-secret";

    // Sign up with a real identity: the seed and the recovery key never leave the client, and
    // the escrow is their ciphertext; none of them may reach a log.
    let identity: serde_json::Value =
        serde_json::from_str(&sn_mls::generate_identity().unwrap()).unwrap();
    let seed = unb64(identity["seed"].as_str().unwrap());
    let key = unb64(identity["public"].as_str().unwrap());
    let recovery_text = sn_mls::recovery_key_generate();
    let recovery = sn_mls::recovery_key_parse(&recovery_text).unwrap();
    let escrow: serde_json::Value =
        serde_json::from_str(&sn_mls::new_identity_escrow(&seed, &recovery).unwrap()).unwrap();
    secrets.push(recovery_text.clone());
    secrets.push(recovery_text.replace('-', ""));
    secrets.extend(forms(&seed));
    secrets.extend(forms(&recovery));
    secrets.push(escrow["escrow"].as_str().unwrap().to_owned());
    let mut body = signup_json("logged_one", ADULT_MONTH, &key, &escrow);
    body["password"] = json!(password);
    let signup = call(
        app,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        Some(body),
    )
    .await;
    assert_eq!(signup.status, 201, "{}", signup.text());
    let sid = signup.sid().unwrap();
    let codes: Vec<String> = signup.json()["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    secrets.extend(codes.iter().cloned());
    secrets.extend(codes.iter().map(|c| c.replace('-', "")));
    secrets.push(sid.clone());
    let stored = stored_secrets(&env, "logged_one").await;
    assert!(stored.len() > 3 * codes.len(), "the hashes were read");
    secrets.extend(stored);

    // A wrong password, a right one, a rotation.
    let wrong = call(
        app,
        "POST",
        "/api/v1/auth/login/password",
        None,
        Some(json!({"username": "logged_one", "password": wrong_password})),
    )
    .await;
    assert_eq!(wrong.status, 401);
    let login = call(
        app,
        "POST",
        "/api/v1/auth/login/password",
        None,
        Some(json!({"username": "logged_one", "password": password})),
    )
    .await;
    assert_eq!(login.status, 200, "{}", login.text());
    let login_sid = login.sid().unwrap();
    secrets.push(login_sid.clone());
    secrets.push(wrong_password.to_owned());
    secrets.push(password.to_owned());
    age_session(&env.db, &login_sid).await;
    let rotated = call(app, "GET", "/api/v1/me", Some(&login_sid), None).await;
    secrets.extend(rotated.sid());

    // A wrong step up, a password change, a recovery with a code.
    let step = call(
        app,
        "POST",
        "/api/v1/me/recovery-codes",
        Some(&sid),
        Some(json!({"password": wrong_password})),
    )
    .await;
    assert_eq!(step.status, 401, "{}", step.text());
    let changed = call(
        app,
        "POST",
        "/api/v1/me/password",
        Some(&sid),
        Some(json!({"current_password": password, "new_password": new_password})),
    )
    .await;
    assert_eq!(changed.status, 204, "{}", changed.text());
    secrets.push(new_password.to_owned());
    secrets.extend(stored_secrets(&env, "logged_one").await);
    let recover_password = "PW-MARKER-0c4417-secret-three";
    let recovered = call(
        app,
        "POST",
        "/api/v1/auth/recover",
        None,
        Some(json!({"username": "logged_one", "recovery_code": codes[0],
            "new_password": recover_password})),
    )
    .await;
    assert_eq!(recovered.status, 200, "{}", recovered.text());
    secrets.push(recover_password.to_owned());
    secrets.extend(recovered.sid());
    secrets.extend(stored_secrets(&env, "logged_one").await);

    // A chat message: a device, a conversation, a send and a report of it. The body is an MLS
    // frame whose ciphertext holds a marker the server must never print.
    let marker: &[u8] = b"MLS-BODY-MARKER-9d2e47c1";
    let person_one = person(app, "chat_one").await;
    let person_two = person(app, "chat_two").await;
    let dev = device(app, &person_one, "phone").await;
    // The device stocks key packages: only their public parts go to the server. What stays on
    // the device is the signature seed (the first half of its pair) and the saved state, which
    // holds the private keys of every unused package.
    let mut client =
        sn_mls::MlsClient::create(&dev.pair, &person_one.id.to_string(), &dev.id.to_string())
            .unwrap();
    let packages: Vec<String> = serde_json::from_str(&client.new_key_packages(5).unwrap()).unwrap();
    let last: String =
        serde_json::from_str(&client.new_last_resort_key_package().unwrap()).unwrap();
    let stocked = call(
        app,
        "POST",
        &format!("/api/v1/devices/{}/key-packages", dev.id),
        Some(&dev.sid),
        Some(json!({"key_packages": packages, "last_resort": last})),
    )
    .await;
    assert_eq!(stocked.status, 204, "{}", stocked.text());
    secrets.extend(forms(&dev.pair[..32]));
    secrets.extend(forms(&client.save().unwrap()));
    let conversation = env.next_id();
    env.exec(&format!(
        "INSERT INTO conversations (id, group_id, is_direct, direct_key, created_by) \
         VALUES ({conversation}, '\\x{}', true, '\\x{}', {}); \
         INSERT INTO conversation_members (conversation_id, user_id, state) \
         VALUES ({conversation}, {}, 1), ({conversation}, {}, 1); \
         INSERT INTO conversation_devices (conversation_id, device_id, added_at_seq) \
         VALUES ({conversation}, {}, 1)",
        "ab".repeat(16),
        "cd".repeat(16),
        person_one.id,
        person_one.id,
        person_two.id,
        dev.id
    ))
    .await;
    let mut mls = vec![0, 1, 0, 2, 16];
    mls.extend_from_slice(&[0xAB; 16]);
    mls.extend_from_slice(&0u64.to_be_bytes());
    mls.push(1);
    mls.push(0);
    mls.push(24);
    mls.extend_from_slice(&[7; 24]);
    mls.push(u8::try_from(marker.len()).unwrap());
    mls.extend_from_slice(marker);
    let sent = call(
        app,
        "POST",
        &format!("/api/v1/conversations/{conversation}/messages"),
        Some(&dev.sid),
        Some(json!({
            "device_id": dev.id.to_string(),
            "client_msg_id": format!("{:032x}", 0xA11CEu64),
            "mls_message": b64(&mls),
        })),
    )
    .await;
    assert_eq!(sent.status, 201, "{}", sent.text());
    secrets.extend(forms(&mls));
    secrets.extend(forms(marker));
    secrets.push(String::from_utf8_lossy(marker).into_owned());
    secrets.push(dev.sid.clone());
    let plaintext = "REPORT-PLAINTEXT-MARKER-3b7f0a";
    let reported = call(
        app,
        "POST",
        "/api/v1/reports",
        Some(&person_one.sid),
        Some(json!({
            "target_type": "message", "category": "terms_spam", "explanation": "spam",
            "conversation_id": conversation.to_string(), "message_seq": 1,
            "message_plaintext": plaintext,
        })),
    )
    .await;
    assert!(
        reported.status < 500,
        "{} {}",
        reported.status,
        reported.text()
    );
    secrets.push(plaintext.to_owned());

    // A failing sign up logs its internal error; it must not carry the password either.
    env.exec("ALTER TABLE identities ADD CONSTRAINT refuse_all CHECK (false) NOT VALID")
        .await;
    let mut body = signup_json("logged_two", ADULT_MONTH, &key, &escrow);
    body["password"] = json!(password);
    let failed = call(
        app,
        "POST",
        "/api/v1/auth/signup/password",
        None,
        Some(body),
    )
    .await;
    assert_eq!(failed.status, 500, "{}", failed.text());

    let text = logs.text();
    assert!(
        text.contains("INSERT INTO"),
        "the capture holds no statement, so it saw nothing: {} bytes",
        text.len()
    );
    let leaked: Vec<&String> = secrets
        .iter()
        .filter(|s| s.len() >= 8 && text.contains(s.as_str()))
        .collect();
    assert!(
        leaked.is_empty(),
        "{} secrets reached the logs, the first of {} characters",
        leaked.len(),
        leaked[0].len()
    );
    env.finish().await;
}
