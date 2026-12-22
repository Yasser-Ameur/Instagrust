//! PERFORMANCE P13 through mls-rs 0.58 with the RustCrypto provider, for comparison with
//! sn-mls: the same calls, group sizes and run counts as `crates/sn-mls/tests/p13`. mls-rs here
//! has no certificate or pin layer, so its "add a device" does less work than sn-mls's.

use mls_rs::client_builder::{MlsConfig, PaddingMode};
use mls_rs::identity::SigningIdentity;
use mls_rs::identity::basic::{BasicCredential, BasicIdentityProvider};
use mls_rs::mls_rules::{DefaultMlsRules, EncryptionOptions};
use mls_rs::{CipherSuite, CipherSuiteProvider, Client, CryptoProvider, ExtensionList, MlsMessage};
use mls_rs_crypto_rustcrypto::RustCryptoProvider;
use wasm_bindgen::prelude::*;
use web_time::Instant;

const CS: CipherSuite = CipherSuite::CURVE25519_AES128;

type Error = Box<dyn std::error::Error>;

/// A client whose commits and proposals travel as private messages, like sn-mls's
/// PURE_CIPHERTEXT policy; the ratchet tree goes in the Welcome by default.
fn client(name: &str) -> Result<Client<impl MlsConfig + use<>>, Error> {
    let crypto = RustCryptoProvider::default();
    let cp = crypto.cipher_suite_provider(CS).ok_or("no cipher suite")?;
    let (secret, public) = cp.signature_key_generate()?;
    let id = SigningIdentity::new(
        BasicCredential::new(name.as_bytes().to_vec()).into_credential(),
        public,
    );
    Ok(Client::builder()
        .identity_provider(BasicIdentityProvider::new())
        .crypto_provider(crypto)
        .mls_rules(
            DefaultMlsRules::new()
                .with_encryption_options(EncryptionOptions::new(true, PaddingMode::None)),
        )
        .signing_identity(id, secret, CS)
        .build())
}

struct Samples {
    name: &'static str,
    ms: Vec<f64>,
}

impl Samples {
    fn line(&self) -> String {
        let mut s = self.ms.clone();
        s.sort_by(f64::total_cmp);
        let at = |p: f64| {
            let rank = ((p / 100.0) * s.len() as f64).ceil() as usize;
            s.get(rank.clamp(1, s.len().max(1)) - 1)
                .copied()
                .unwrap_or(f64::NAN)
        };
        format!(
            "{:<44} runs {:>3}  p50 {:>9.3} ms  p99 {:>9.3} ms",
            self.name,
            self.ms.len(),
            at(50.0),
            at(99.0)
        )
    }
}

fn time<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let t = Instant::now();
    let out = f();
    (out, t.elapsed().as_secs_f64() * 1000.0)
}

fn commit_processing(size: usize, runs: usize, name: &'static str) -> Result<Samples, Error> {
    let creator = client("creator")?;
    let mut group = creator.create_group(ExtensionList::default(), Default::default(), None)?;
    let others = (1..size)
        .map(|i| client(&format!("m{i}")))
        .collect::<Result<Vec<_>, _>>()?;
    let mut builder = group.commit_builder();
    for c in &others {
        builder = builder.add_member(c.generate_key_package_message(
            Default::default(),
            Default::default(),
            None,
        )?)?;
    }
    let commit = builder.build()?;
    group.apply_pending_commit()?;
    let welcome = commit.welcome_messages.first().ok_or("no welcome")?;
    let (mut member, _) = others
        .first()
        .ok_or("no member")?
        .join_group(None, welcome, None)?;
    let mut ms = Vec::new();
    for i in 0..runs {
        let extra = client(&format!("x{i}"))?;
        let kp =
            extra.generate_key_package_message(Default::default(), Default::default(), None)?;
        let commit = group.commit_builder().add_member(kp)?.build()?;
        group.apply_pending_commit()?;
        let bytes = commit.commit_message.to_bytes()?;
        let (r, t) = time(|| member.process_incoming_message(MlsMessage::from_bytes(&bytes)?));
        r?;
        ms.push(t);
        let index = group
            .roster()
            .members()
            .iter()
            .find(|m| {
                m.signing_identity
                    .credential
                    .as_basic()
                    .is_some_and(|b| b.identifier == format!("x{i}").into_bytes())
            })
            .map(|m| m.index)
            .ok_or("added member not found")?;
        let commit = group.commit_builder().remove_member(index)?.build()?;
        group.apply_pending_commit()?;
        let bytes = commit.commit_message.to_bytes()?;
        let (r, t) = time(|| member.process_incoming_message(MlsMessage::from_bytes(&bytes)?));
        r?;
        ms.push(t);
    }
    Ok(Samples { name, ms })
}

/// The P13 lines, one per measured call.
pub fn run(runs: usize) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    let (mut create, mut packages) = (Vec::new(), Vec::new());
    for i in 0..runs.min(20) {
        let (c, t) = time(|| client(&format!("c{i}")));
        let c = c?;
        create.push(t);
        let (r, t) = time(|| {
            (0..100)
                .map(|_| {
                    c.generate_key_package_message(Default::default(), Default::default(), None)
                })
                .collect::<Result<Vec<_>, _>>()
        });
        r?;
        packages.push(t);
    }
    out.push(Samples {
        name: "create client",
        ms: create,
    });
    out.push(Samples {
        name: "generate 100 key packages",
        ms: packages,
    });

    let a = client("alice")?;
    let b = client("bob")?;
    let kib = vec![0x61u8; 1024];
    let (mut g, mut ad, mut en, mut total, mut de) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..runs {
        let kp = b.generate_key_package_message(Default::default(), Default::default(), None)?;
        let (group, t1) =
            time(|| a.create_group(ExtensionList::default(), Default::default(), None));
        let mut group = group?;
        let (commit, t2) = time(|| -> Result<_, Error> {
            let c = group.commit_builder().add_member(kp)?.build()?;
            group.apply_pending_commit()?;
            Ok(c)
        });
        let commit = commit?;
        let (message, t3) = time(|| group.encrypt_application_message(&kib, vec![]));
        let message = message?.to_bytes()?;
        g.push(t1);
        ad.push(t2);
        en.push(t3);
        total.push(t1 + t2 + t3);
        let (mut joined, _) = b.join_group(
            None,
            commit.welcome_messages.first().ok_or("no welcome")?,
            None,
        )?;
        let (r, t4) = time(|| joined.process_incoming_message(MlsMessage::from_bytes(&message)?));
        r?;
        de.push(t4);
    }
    out.push(Samples {
        name: "create group",
        ms: g,
    });
    out.push(Samples {
        name: "add a device (commit, welcome, apply)",
        ms: ad,
    });
    out.push(Samples {
        name: "encrypt 1 KiB",
        ms: en,
    });
    out.push(Samples {
        name: "P13 create+add+encrypt (target p99 50 ms)",
        ms: total,
    });
    out.push(Samples {
        name: "P13 process 1 KiB (target p99 5 ms)",
        ms: de,
    });
    out.push(commit_processing(
        2,
        runs.min(20),
        "process a commit, 2 member group",
    )?);
    out.push(commit_processing(
        50,
        runs.min(20),
        "process a commit, 50 member group",
    )?);
    Ok(out.iter().map(Samples::line).collect())
}

/// The browser entry: the P13 lines joined by newlines, or the error.
#[wasm_bindgen]
pub fn run_p13() -> String {
    match run(100) {
        Ok(lines) => lines.join("\n"),
        Err(e) => format!("error: {e}"),
    }
}
