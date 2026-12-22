#![cfg(target_arch = "wasm32")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test helpers fail the test by panicking, like the tests themselves"
)]

//! The wasm module in a JavaScript engine: identity, escrow, a two device group and STREAM,
//! called through the same functions the web client binds. Without a browser variable the
//! runner uses Node.js; `WASM_BINDGEN_USE_BROWSER=1` with a driver runs it in that browser.

use sn_mls::wasm;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen_test::{console_log, wasm_bindgen_test};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(thread_local_v2, js_namespace = navigator, js_name = userAgent)]
    static USER_AGENT: String;
    /// JavaScript's `String(value)`: for an Error, "Error: " and its message.
    #[wasm_bindgen(js_name = String)]
    fn js_string(value: &wasm_bindgen::JsValue) -> String;
}

/// The message of a JsError, as JavaScript shows it.
fn message(error: wasm_bindgen::JsError) -> String {
    js_string(&wasm_bindgen::JsValue::from(error))
}

#[wasm_bindgen_test]
fn wasm_roundtrip() {
    let agent = USER_AGENT.with(Clone::clone);
    console_log!("wasm_roundtrip runs in {agent}");
    if agent.starts_with("Node.js") {
        console_log!(
            "SKIPPED browser: this run is Node.js; a browser run needs WASM_BINDGEN_USE_BROWSER=1 and chromedriver or geckodriver"
        );
    }
    let identity: serde_json::Value =
        serde_json::from_str(&wasm::generate_identity().unwrap()).unwrap();
    let b64 = |s: &serde_json::Value| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(s.as_str().unwrap())
            .unwrap()
    };
    let seed = b64(&identity["seed"]);
    let public = b64(&identity["public"]);

    let recovery = wasm::recovery_key_parse(&wasm::recovery_key_generate()).unwrap();
    let salt = [5u8; 16];
    let escrow = wasm::seal_identity_escrow(&seed, &recovery, &salt).unwrap();
    assert_eq!(escrow.len(), 48);
    assert_eq!(
        wasm::open_identity_escrow(&escrow, &recovery, &salt).unwrap(),
        seed
    );

    let now = 1_800_000_000_000i64;
    let mut devices = Vec::new();
    for (user, dev) in [("1", "10"), ("2", "20"), ("3", "30")] {
        let keypair = wasm::generate_signature_keypair().unwrap();
        let key = wasm::signature_public_key(&keypair).unwrap();
        let cert = wasm::sign_device_certificate(&seed, user, dev, &key, now - 1, now + 1).unwrap();
        assert!(wasm::verify_device_certificate(
            &public,
            user,
            dev,
            &key,
            now - 1,
            now + 1,
            &cert,
            now
        ));
        devices.push((
            wasm::MlsClient::create(&keypair, user, dev).unwrap(),
            key,
            cert,
            keypair,
        ));
    }
    let (mut c, c_key, c_cert, _) = devices.pop().unwrap();
    let (mut b, b_key, b_cert, _) = devices.pop().unwrap();
    let (mut a, a_key, a_cert, _) = devices.pop().unwrap();
    let enc = |bytes: &[u8]| {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    // One identity serves both users here; the pins and directory name it for user 2.
    let directory = serde_json::json!([{
        "user_id": "2", "identity_key": enc(&public), "identity_seq": 1, "prev_identity_key": null,
        "rotation_signature": null, "rotation_due": false, "identity_reset_at": null,
        "devices": [{ "id": "20", "signature_key": enc(&b_key), "certificate": enc(&b_cert),
                      "issued_at_ms": now - 1, "expires_at_ms": now + 1 }]
    }])
    .to_string();
    let pins = serde_json::json!({ "2": { "identity_key": enc(&public), "seq": 1 } }).to_string();
    let pins_out: serde_json::Value =
        serde_json::from_str(&wasm::update_pins(&directory, &pins).unwrap()).unwrap();
    assert_eq!(pins_out["changed"], serde_json::json!([]));

    let both = serde_json::json!([{
        "user_id": "1", "identity_key": enc(&public), "identity_seq": 1, "prev_identity_key": null,
        "rotation_signature": null, "rotation_due": false, "identity_reset_at": null,
        "devices": [{ "id": "10", "signature_key": enc(&a_key), "certificate": enc(&a_cert),
                      "issued_at_ms": now - 1, "expires_at_ms": now + 1 }]
    }, serde_json::from_str::<serde_json::Value>(&directory).unwrap()[0].clone()])
    .to_string();
    let both_pins = serde_json::json!({
        "1": { "identity_key": enc(&public), "seq": 1 },
        "2": { "identity_key": enc(&public), "seq": 1 }
    })
    .to_string();
    let packages: Vec<String> = serde_json::from_str(&b.new_key_packages(1).unwrap()).unwrap();
    let entry =
        serde_json::json!([{ "user_id": "2", "device_id": "20", "key_package": packages[0] }])
            .to_string();
    let group = a.create_group().unwrap();
    let out: serde_json::Value = serde_json::from_str(
        &a.add_devices(&group, &entry, &directory, &pins, now)
            .unwrap(),
    )
    .unwrap();
    a.merge_pending_commit(&group).unwrap();
    let joined: serde_json::Value = serde_json::from_str(
        &b.join(
            out["welcome"].as_str().unwrap(),
            &group,
            "1",
            "[\"10\",\"20\"]",
            "[\"20\"]",
            &both,
            &both_pins,
            now,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(joined["members"][0]["signature_key"], enc(&a_key));
    let msg: serde_json::Value =
        serde_json::from_str(&a.encrypt(&group, b"over wasm").unwrap()).unwrap();
    let got: serde_json::Value = serde_json::from_str(
        &b.process(
            msg["mls_message"].as_str().unwrap(),
            "[]",
            "[]",
            "[]",
            "{}",
            now,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(b64(&got["plaintext"]), b"over wasm");

    let saved = b.save().unwrap();
    let mut b2 = wasm::MlsClient::load(&saved).unwrap();
    let msg: serde_json::Value =
        serde_json::from_str(&a.encrypt(&group, b"after load").unwrap()).unwrap();
    let got: serde_json::Value = serde_json::from_str(
        &b2.process(
            msg["mls_message"].as_str().unwrap(),
            "[]",
            "[]",
            "[]",
            "{}",
            now,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(b64(&got["plaintext"]), b"after load");
    // An application message: the declared lists are not read.
    let msg: serde_json::Value =
        serde_json::from_str(&a.encrypt(&group, b"lists unread").unwrap()).unwrap();
    let got: serde_json::Value = serde_json::from_str(
        &b.process(
            msg["mls_message"].as_str().unwrap(),
            "not json",
            "x",
            "[]",
            "{}",
            now,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(b64(&got["plaintext"]), b"lists unread");

    // A real add: Bob's client processes it with the lists the server declares, Alice's own
    // copy comes back as her own, and Carol's device joins with the roster the server names.
    let carol = serde_json::json!([{
        "user_id": "3", "identity_key": enc(&public), "identity_seq": 1, "prev_identity_key": null,
        "rotation_signature": null, "rotation_due": false, "identity_reset_at": null,
        "devices": [{ "id": "30", "signature_key": enc(&c_key), "certificate": enc(&c_cert),
                      "issued_at_ms": now - 1, "expires_at_ms": now + 1 }]
    }]);
    let carol_pins =
        serde_json::json!({ "3": { "identity_key": enc(&public), "seq": 1 } }).to_string();
    let packages: Vec<String> = serde_json::from_str(&c.new_key_packages(1).unwrap()).unwrap();
    let entry =
        serde_json::json!([{ "user_id": "3", "device_id": "30", "key_package": packages[0] }])
            .to_string();
    let added: serde_json::Value = serde_json::from_str(
        &a.add_devices(&group, &entry, &carol.to_string(), &carol_pins, now)
            .unwrap(),
    )
    .unwrap();
    a.merge_pending_commit(&group).unwrap();
    let commit = added["commit"].as_str().unwrap();
    let own: serde_json::Value =
        serde_json::from_str(&a.process(commit, "[]", "[]", "[]", "{}", now).unwrap()).unwrap();
    assert_eq!(own["kind"], "own");
    let processed: serde_json::Value = serde_json::from_str(
        &b.process(
            commit,
            "[\"30\"]",
            "[]",
            &carol.to_string(),
            &carol_pins,
            now,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(processed["kind"], "commit");
    assert_eq!(processed["added"][0]["device_id"], "30");
    let mut everyone: Vec<serde_json::Value> = serde_json::from_str(&both).unwrap();
    everyone.push(carol[0].clone());
    let everyone = serde_json::Value::Array(everyone).to_string();
    let everyone_pins = serde_json::json!({
        "1": { "identity_key": enc(&public), "seq": 1 },
        "2": { "identity_key": enc(&public), "seq": 1 },
        "3": { "identity_key": enc(&public), "seq": 1 }
    })
    .to_string();
    let three = "[\"10\",\"20\",\"30\"]";
    let epoch = a.epoch(&group).unwrap().to_string();
    // The epoch is a canonical decimal string; any other spelling is Input.
    for bad in [
        "",
        "02",
        "+2",
        " 2",
        "2 ",
        "-1",
        "2.0",
        "0x2",
        "18446744073709551616",
    ] {
        let refused = c
            .join(
                added["welcome"].as_str().unwrap(),
                &group,
                bad,
                three,
                "[\"30\"]",
                &everyone,
                &everyone_pins,
                now,
            )
            .unwrap_err();
        let text = message(refused);
        assert!(text.contains("input: "), "{bad:?}: {text}");
    }
    // An epoch other than the Welcome's is Untrusted.
    let refused = c
        .join(
            added["welcome"].as_str().unwrap(),
            &group,
            "18446744073709551615",
            three,
            "[\"30\"]",
            &everyone,
            &everyone_pins,
            now,
        )
        .unwrap_err();
    let text = message(refused);
    assert!(text.contains("untrusted: "), "{text}");
    // The roster the server names must match: without Bob's device it does not.
    assert!(
        c.join(
            added["welcome"].as_str().unwrap(),
            &group,
            &epoch,
            "[\"10\",\"30\"]",
            "[\"30\"]",
            &everyone,
            &everyone_pins,
            now
        )
        .is_err()
    );
    c.join(
        added["welcome"].as_str().unwrap(),
        &group,
        &epoch,
        three,
        "[\"30\"]",
        &everyone,
        &everyone_pins,
        now,
    )
    .unwrap();
    assert_eq!(c.epoch(&group).unwrap(), a.epoch(&group).unwrap());

    let key = wasm::stream_random_key();
    let plain = vec![7u8; 3 * 65_536 + 3];
    let sealed = wasm::stream_seal(&key, &plain).unwrap();
    assert_eq!(wasm::stream_open(&key, &sealed).unwrap(), plain);
    assert!(wasm::stream_open(&key, &sealed[..sealed.len() - 1]).is_err());

    // The chunked classes give the same stream, and the fresh-salt escrow opens.
    let key = wasm::stream_random_key();
    let mut sealer = wasm::StreamSealer::new(&key).unwrap();
    let mut chunked = sealer.update(&plain[..70_000]).unwrap();
    chunked.extend(sealer.finish(&plain[70_000..]).unwrap());
    let mut opener = wasm::StreamOpener::new(&key).unwrap();
    let mut back = opener.update(&chunked).unwrap();
    back.extend(opener.finish(&[]).unwrap());
    assert_eq!(back, plain);
    let fresh: serde_json::Value =
        serde_json::from_str(&wasm::new_identity_escrow(&seed, &recovery).unwrap()).unwrap();
    let salt = b64(&fresh["escrow_salt"]);
    assert_eq!(
        wasm::open_identity_escrow(&b64(&fresh["escrow"]), &recovery, &salt).unwrap(),
        seed
    );

    // The completion bindings: a self update with its declaration, the security code, and an
    // archive that carries the pins.
    let update: serde_json::Value = serde_json::from_str(&a.self_update(&group).unwrap()).unwrap();
    a.merge_pending_commit(&group).unwrap();
    let commit = update["commit"].as_str().unwrap();
    // A declaration the commit does not match is refused and changes nothing.
    assert!(
        b.process(commit, "[]", "[\"10\"]", "[]", "{}", now)
            .is_err()
    );
    assert!(b.process(commit, "[\"x\"]", "[]", "[]", "{}", now).is_err());
    let processed: serde_json::Value =
        serde_json::from_str(&b.process(commit, "[]", "[]", "[]", "{}", now).unwrap()).unwrap();
    assert_eq!(processed["kind"], "commit");
    assert_eq!(b.epoch(&group).unwrap(), a.epoch(&group).unwrap());
    let code = a
        .security_code(&group, "1", "2", &both, &both_pins, now)
        .unwrap();
    // The client's own user needs a pin too.
    assert!(
        a.security_code(&group, "1", "2", &both, &pins, now)
            .is_err()
    );
    assert_eq!(code.split(' ').count(), 12);
    // The peer's key is its pin: no pin, no code.
    assert!(a.security_code(&group, "1", "2", &both, "{}", now).is_err());

    // A re-add: Bob's device is removed and added again in one commit, and its client, which
    // still holds the group, joins from it: the newer Welcome replaces the held copy.
    let held = b.epoch(&group).unwrap();
    let fresh: Vec<String> = serde_json::from_str(&b.new_key_packages(1).unwrap()).unwrap();
    let device = serde_json::json!({ "user_id": "2", "device_id": "20" }).to_string();
    let readd: serde_json::Value = serde_json::from_str(
        &a.readd_device(&group, &device, &fresh[0], &directory, &pins, now)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(readd["added"], readd["removed"]);
    a.merge_pending_commit(&group).unwrap();
    let epoch = a.epoch(&group).unwrap().to_string();
    // Without Alice's pin the roster does not pass, and the held copy stays.
    assert!(
        b.join(
            readd["welcome"].as_str().unwrap(),
            &group,
            &epoch,
            three,
            "[\"20\"]",
            &everyone,
            &pins,
            now
        )
        .is_err()
    );
    assert_eq!(b.epoch(&group).unwrap(), held);
    b.join(
        readd["welcome"].as_str().unwrap(),
        &group,
        &epoch,
        three,
        "[\"20\"]",
        &everyone,
        &everyone_pins,
        now,
    )
    .unwrap();
    assert_eq!(b.epoch(&group).unwrap(), held + 1);
    assert_eq!(b.epoch(&group).unwrap(), a.epoch(&group).unwrap());
    b.forget_group(&group).unwrap();
    assert!(b.epoch(&group).is_err());

    let keys = wasm::archive_new_link_keys().unwrap();
    let (link_private, link_public) = keys.split_at(32);
    let archive = wasm::archive_seal_link_to(
        link_public,
        "11",
        "10",
        "https://app.example",
        &seed,
        1,
        &pins,
        "[]",
    )
    .unwrap();
    let opened: serde_json::Value = serde_json::from_str(
        &wasm::archive_open_link_with(link_private, "11", "10", "https://app.example", &archive)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(b64(&opened["identity_seed"]), seed);
    assert_eq!(
        opened["pins"],
        serde_json::from_str::<serde_json::Value>(&pins).unwrap()
    );
    // The new device signs its link key with its device key, and the other device checks it.
    let device_pair = wasm::generate_signature_keypair().unwrap();
    let device_key = wasm::signature_public_key(&device_pair).unwrap();
    let signature = wasm::archive_sign_link_key(
        &device_pair,
        "11",
        "https://app.example",
        1_800_000_600_000,
        link_public,
    )
    .unwrap();
    assert!(wasm::archive_verify_link_key(
        &device_key,
        "11",
        "https://app.example",
        1_800_000_600_000,
        link_public,
        &signature
    ));
    assert!(!wasm::archive_verify_link_key(
        &device_key,
        "12",
        "https://app.example",
        1_800_000_600_000,
        link_public,
        &signature
    ));
    let backup_salt = wasm::archive_new_backup_salt().unwrap();
    let backup_key = wasm::archive_backup_key(&recovery).unwrap();
    let backup = wasm::archive_seal_backup(&backup_key, &backup_salt, &pins, "[]").unwrap();
    let opened: serde_json::Value = serde_json::from_str(
        &wasm::archive_open_backup(&backup_key, &backup_salt, &backup).unwrap(),
    )
    .unwrap();
    assert_eq!(opened["messages"], serde_json::json!([]));
}
