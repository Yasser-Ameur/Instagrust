#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The JSON shapes listed under DESIGN 4.2.14: every input shape is read from a fixture string,
//! and every output has the keys and value kinds of its fixture.

mod common;

use common::*;
use serde_json::{Value, json};
use sn_mls::update_pins;

/// Fails unless `actual` has the keys and value kinds of `fixture`. Arrays are compared element
/// by element against the fixture's first element, and a non empty fixture array needs a non
/// empty actual array, so every element shape is really checked; an empty fixture array needs an
/// empty one. `null` in the fixture also accepts a string.
fn same_shape(fixture: &Value, actual: &Value, path: &str) {
    match (fixture, actual) {
        (Value::Object(f), Value::Object(a)) => {
            let fk: Vec<&String> = f.keys().collect();
            let ak: Vec<&String> = a.keys().collect();
            assert_eq!(fk, ak, "keys at {path}");
            for (k, v) in f {
                same_shape(v, &a[k], &format!("{path}.{k}"));
            }
        }
        (Value::Array(f), Value::Array(a)) => match f.first() {
            Some(first) => {
                assert!(!a.is_empty(), "empty array at {path}: no element to check");
                for (i, v) in a.iter().enumerate() {
                    same_shape(first, v, &format!("{path}[{i}]"));
                }
            }
            None => assert!(a.is_empty(), "array at {path} should be empty: {actual}"),
        },
        (Value::Null, Value::Null | Value::String(_)) => {}
        (Value::String(_), Value::String(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::Bool(_), Value::Bool(_)) => {}
        _ => panic!("kind at {path}: fixture {fixture}, actual {actual}"),
    }
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn json_shapes_golden() {
    inputs_parse();
    let dev = json!({ "user_id": "1", "device_id": "2" });
    let identity = parse(&sn_mls::generate_identity().unwrap());
    same_shape(
        &json!({ "seed": "b64", "public": "b64" }),
        &identity,
        "identity",
    );

    let alice = user(1);
    let bob = user(2);
    let mut a = device(&alice, 10);
    let mut b = device(&bob, 20);

    let packages = parse(&b.client.new_key_packages(3).unwrap());
    same_shape(&json!(["b64"]), &packages, "key packages");
    assert_eq!(packages.as_array().unwrap().len(), 3);
    let last = parse(&b.client.new_last_resort_key_package().unwrap());
    assert!(last.is_string(), "the last-resort package is a JSON string");

    let group = a.client.create_group().unwrap();
    assert!(!group.starts_with('"'), "create_group returns bare base64");
    assert_eq!(unb64(&group).len(), 16);

    let out = add(
        &mut a,
        &group,
        &[directory(&bob, &[&b])],
        &pins(&[&bob]),
        &mut [&mut b],
    );
    let commit_out =
        json!({ "commit": "b64", "welcome": "b64", "epoch": 0, "added": [dev], "removed": [] });
    same_shape(&commit_out, &out, "CommitOut");

    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    let joined = join(
        &mut b,
        out["welcome"].as_str().unwrap(),
        &roster(&a, &group),
        &both,
    );
    let member = json!({ "user_id": "1", "device_id": "2", "signature_key": "b64" });
    same_shape(
        &json!({ "group_id": "b64", "epoch": 1, "members": [member] }),
        &joined,
        "Joined",
    );

    let encrypted = parse(&a.client.encrypt(&group, b"hi").unwrap());
    same_shape(
        &json!({ "mls_message": "b64", "epoch": 1 }),
        &encrypted,
        "Encrypted",
    );

    let processed = parse(
        &b.client
            .recv(encrypted["mls_message"].as_str().unwrap())
            .unwrap(),
    );
    same_shape(
        &json!({ "kind": "application", "sender": dev, "plaintext": "b64" }),
        &processed,
        "Processed application",
    );

    let carol = user(3);
    let mut c = device(&carol, 30);
    let out = add(
        &mut a,
        &group,
        &[directory(&carol, &[&c])],
        &pins(&[&carol]),
        &mut [&mut c],
    );
    // A received commit lists each added and removed leaf with its credential and key.
    let leaf = json!({ "user_id": "1", "device_id": "2", "signature_key": "b64" });
    let processed = apply(&mut b, &out, &trust(&[(&carol, &[&c])]));
    same_shape(
        &json!({ "kind": "commit", "group_id": "b64", "epoch": 2, "added": [leaf], "removed": [] }),
        &processed,
        "Processed commit adding",
    );

    let removal: Value = parse(
        &a.client
            .remove_devices(&group, &json!([c.dev()]).to_string())
            .unwrap(),
    );
    let removal_out =
        json!({ "commit": "b64", "welcome": null, "epoch": 2, "added": [], "removed": [dev] });
    same_shape(&removal_out, &removal, "CommitOut of a removal");
    assert_eq!(removal["welcome"], Value::Null);
    a.client.merge_pending_commit(&group).unwrap();
    let processed = apply(&mut b, &removal, &Trust::none());
    same_shape(
        &json!({ "kind": "commit", "group_id": "b64", "epoch": 3, "added": [], "removed": [leaf] }),
        &processed,
        "Processed commit removing",
    );

    let members = parse(&a.client.members(&group).unwrap());
    same_shape(
        &json!([{ "user_id": "1", "device_id": "2", "signature_key": "b64" }]),
        &members,
        "Members",
    );

    // A rotation of bob's identity, so `changed` has an element.
    let rotated = user(2);
    let signature = sn_mls::sign_rotation(&bob.seed, "2", 2, &rotated.public).unwrap();
    let mut rotated_dir = directory(&rotated, &[]);
    rotated_dir["identity_seq"] = json!(2);
    rotated_dir["prev_identity_key"] = json!(b64(&bob.public));
    rotated_dir["rotation_signature"] = json!(b64(&signature));
    let pins_out =
        parse(&update_pins(&json!([rotated_dir]).to_string(), &pins(&[&alice, &bob])).unwrap());
    assert_eq!(pins_out["changed"].as_array().unwrap().len(), 1);
    same_shape(
        &json!({
            "pins": { "1": { "identity_key": "b64", "seq": 1 }, "2": { "identity_key": "b64", "seq": 1 } },
            "changed": [{ "user_id": "1", "kind": "rotated" }],
        }),
        &pins_out,
        "update_pins",
    );
}

/// The input fixtures of DESIGN 4.2.14 with well formed values. Each call gets past parsing and
/// fails on what the values mean, never with `Input` (the error for unreadable JSON).
fn inputs_parse() {
    let key = b64(&[7u8; 32]);
    let directories = format!(
        r#"[{{"user_id":"1","identity_key":"{key}","identity_seq":1,"prev_identity_key":null,"rotation_signature":null,
             "rotation_due":false,"identity_reset_at":null,
             "devices":[{{"id":"2","signature_key":"{key}","certificate":"{sig}","issued_at_ms":1,"expires_at_ms":2}}]}}]"#,
        sig = b64(&[0u8; 64])
    );
    let pins_json = format!(r#"{{"1":{{"identity_key":"{key}","seq":1}}}}"#);
    let key_packages = r#"[{"user_id":"1","device_id":"2","key_package":"AAAA"}]"#;
    let devices = r#"[{"user_id":"1","device_id":"2"}]"#;

    let out = parse(&update_pins(&directories, &pins_json).unwrap());
    assert_eq!(out["changed"], json!([]));
    assert_eq!(out["pins"], parse(&pins_json));

    let alice = user(5);
    let mut a = device(&alice, 50);
    let group = a.client.create_group().unwrap();
    let r = a
        .client
        .add_devices(&group, key_packages, &directories, &pins_json, 1);
    assert!(matches!(r, Err(sn_mls::MlsError::Untrusted(_))), "{r:?}");
    let r = a.client.remove_devices(&group, devices);
    assert!(matches!(r, Err(sn_mls::MlsError::State(_))), "{r:?}");

    // A directory written by the server with an unknown field is still read.
    let extended =
        directories.replacen("\"rotation_due\"", "\"later_field\":1,\"rotation_due\"", 1);
    update_pins(&extended, &pins_json).unwrap();
}
