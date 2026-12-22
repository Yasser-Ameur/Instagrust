//! The timings of PERFORMANCE P13, shared by the native run and the browser run, which pass in
//! their own clock in milliseconds.

#![allow(
    dead_code,
    reason = "the timing run and the max group build are used by different test binaries"
)]

use crate::common::*;
use serde_json::{Value, json};
use sn_mls::stream;

pub struct Samples {
    pub name: &'static str,
    pub ms: Vec<f64>,
}

impl Samples {
    fn percentile(&self, p: f64) -> f64 {
        let mut sorted = self.ms.clone();
        sorted.sort_by(f64::total_cmp);
        let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
        sorted[rank.clamp(1, sorted.len()) - 1]
    }

    pub fn line(&self) -> String {
        format!(
            "{:<44} runs {:>3}  p50 {:>9.3} ms  p99 {:>9.3} ms",
            self.name,
            self.ms.len(),
            self.percentile(50.0),
            self.percentile(99.0)
        )
    }
}

fn time<T>(clock: &dyn Fn() -> f64, f: impl FnOnce() -> T) -> (T, f64) {
    let start = clock();
    let out = f();
    (out, clock() - start)
}

/// A creator with `size - 1` other users of one device each, all added in one commit, and the
/// first of them joined. Returns (creator, joined member, group id).
fn group_of(size: u64, base: u64) -> (Device, Device, String) {
    let creator_user = user(base);
    let mut creator = device(&creator_user, base * 10);
    let group = creator.client.create_group().unwrap();
    let users: Vec<User> = (1..size).map(|i| user(base + i)).collect();
    let mut devices: Vec<Device> = users
        .iter()
        .map(|u| device(u, u.id.parse::<u64>().unwrap() * 10))
        .collect();
    let dirs: Vec<Value> = users
        .iter()
        .zip(&devices)
        .map(|(u, d)| directory(u, &[d]))
        .collect();
    let user_refs: Vec<&User> = users.iter().collect();
    let pins_json = pins(&user_refs);
    let mut targets: Vec<&mut Device> = devices.iter_mut().collect();
    let out = add(&mut creator, &group, &dirs, &pins_json, &mut targets);
    let mut member = devices.swap_remove(0);
    let mut all_dirs = dirs;
    all_dirs.push(directory(&creator_user, &[&creator]));
    let mut all_users = user_refs;
    all_users.push(&creator_user);
    let all = trust_of(&all_dirs, &all_users);
    let r = roster(&creator, &group);
    join(&mut member, out["welcome"].as_str().unwrap(), &r, &all);
    (creator, member, group)
}

/// Commits in a group of `size`: the creator adds one device, the member processes it, then the
/// creator removes it and the member processes that. Both commits are timed on the member.
fn commit_processing(
    clock: &dyn Fn() -> f64,
    size: u64,
    runs: usize,
    name: &'static str,
) -> Samples {
    let base = 100_000 + size * 1_000;
    let (mut creator, mut member, group) = group_of(size, base);
    let mut ms = Vec::new();
    for i in 0..runs as u64 {
        let extra_user = user(base + 900 + i);
        let mut extra = device(&extra_user, (base + 900 + i) * 10);
        let out = add(
            &mut creator,
            &group,
            &[directory(&extra_user, &[&extra])],
            &pins(&[&extra_user]),
            &mut [&mut extra],
        );
        let with_extra = trust(&[(&extra_user, &[&extra])]);
        let (_, t) = time(clock, || apply(&mut member, &out, &with_extra));
        ms.push(t);
        let removal: Value = serde_json::from_str(
            &creator
                .client
                .remove_devices(&group, &json!([extra.dev()]).to_string())
                .unwrap(),
        )
        .unwrap();
        creator.client.merge_pending_commit(&group).unwrap();
        let (_, t) = time(clock, || apply(&mut member, &removal, &Trust::none()));
        ms.push(t);
    }
    Samples { name, ms }
}

pub fn run(clock: &dyn Fn() -> f64, runs: usize) -> Vec<Samples> {
    let mut out = Vec::new();
    let kib = vec![0x61u8; 1024];

    let mut create = Vec::new();
    let mut packages = Vec::new();
    for i in 0..runs.min(20) as u64 {
        let u = user(1 + i);
        let keypair = sn_mls::generate_signature_keypair().unwrap();
        let (client, t) = time(clock, || {
            sn_mls::MlsClient::create(&keypair, &u.id, "1").unwrap()
        });
        create.push(t);
        let mut client = client;
        let (_, t) = time(clock, || client.new_key_packages(100).unwrap());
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

    // P13 target: create_group + add_devices of one device + encrypt 1 KiB, at most 50 ms p99.
    let alice = user(7);
    let bob = user(8);
    let mut a = device(&alice, 70);
    let mut b = device(&bob, 80);
    let dirs = Value::Array(vec![directory(&bob, &[&b])]).to_string();
    let pins_json = pins(&[&bob]);
    let both = trust(&[(&alice, &[&a]), (&bob, &[&b])]);
    let (mut group_ms, mut add_ms, mut enc_ms, mut total_ms, mut dec_ms) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..runs {
        let entry = Value::Array(vec![b.key_package_entry()]).to_string();
        let (group, t1) = time(clock, || a.client.create_group().unwrap());
        let (out_add, t2) = time(clock, || {
            let o = a
                .client
                .add_devices(&group, &entry, &dirs, &pins_json, NOW)
                .unwrap();
            a.client.merge_pending_commit(&group).unwrap();
            o
        });
        let (message, t3) = time(clock, || a.client.encrypt(&group, &kib).unwrap());
        group_ms.push(t1);
        add_ms.push(t2);
        enc_ms.push(t3);
        total_ms.push(t1 + t2 + t3);
        let out_add: Value = serde_json::from_str(&out_add).unwrap();
        let r = roster(&a, &group);
        join(&mut b, out_add["welcome"].as_str().unwrap(), &r, &both);
        let message: Value = serde_json::from_str(&message).unwrap();
        let (_, t4) = time(clock, || {
            b.client
                .recv(message["mls_message"].as_str().unwrap())
                .unwrap()
        });
        dec_ms.push(t4);
    }
    out.push(Samples {
        name: "create group",
        ms: group_ms,
    });
    out.push(Samples {
        name: "add a device (commit, welcome, merge)",
        ms: add_ms,
    });
    out.push(Samples {
        name: "encrypt 1 KiB",
        ms: enc_ms,
    });
    out.push(Samples {
        name: "P13 create+add+encrypt (target p99 50 ms)",
        ms: total_ms,
    });
    out.push(Samples {
        name: "P13 process 1 KiB (target p99 5 ms)",
        ms: dec_ms,
    });

    out.push(commit_processing(
        clock,
        2,
        runs.min(20),
        "process a commit, 2 member group",
    ));
    out.push(commit_processing(
        clock,
        50,
        runs.min(20),
        "process a commit, 50 member group",
    ));

    let ten = vec![0x5au8; 10 << 20];
    let mut seal_ms = Vec::new();
    for _ in 0..runs.min(5) {
        let (_, t) = time(clock, || stream::seal(&stream::random_key(), &ten));
        seal_ms.push(t);
    }
    out.push(Samples {
        name: "stream encrypt 10 MiB",
        ms: seal_ms,
    });
    out
}

/// The largest group of DESIGN 4.10.10: 64 users with 8 devices each, 512 leaves.
pub struct MaxGroup {
    pub leaves: usize,
    pub largest_commit: usize,
    pub largest_welcome: usize,
    pub last_commit: usize,
    pub last_welcome: usize,
    pub add_one_ms: f64,
    pub process_one_ms: f64,
}

impl MaxGroup {
    pub fn lines(&self) -> Vec<String> {
        vec![
            format!("max group: {} leaves", self.leaves),
            format!(
                "largest commit {} B, largest welcome {} B (caps 524288 B each)",
                self.largest_commit, self.largest_welcome
            ),
            format!(
                "adding the 512th device: commit {} B, welcome {} B, add {:.3} ms, a member processes it in {:.3} ms",
                self.last_commit, self.last_welcome, self.add_one_ms, self.process_one_ms
            ),
        ]
    }
}

/// Builds the 512 leaf group in commits of at most 64 adds (DESIGN 4.10.10, `max_group_build`):
/// 511 leaves first, then the 512th device alone, timed.
pub fn max_group(clock: &dyn Fn() -> f64) -> MaxGroup {
    let users: Vec<User> = (0..64u64).map(|u| user(70_000 + u)).collect();
    let mut devices: Vec<Device> = users
        .iter()
        .flat_map(|u| {
            let id: u64 = u.id.parse().unwrap();
            (0..8u64).map(move |d| (u, id * 100 + d))
        })
        .map(|(u, d)| device(u, d))
        .collect();
    let dirs: Vec<Value> = users
        .iter()
        .map(|u| {
            let own: Vec<&Device> = devices.iter().filter(|d| d.user_id == u.id).collect();
            directory(u, &own)
        })
        .collect();
    let user_refs: Vec<&User> = users.iter().collect();
    let pins_json = pins(&user_refs);
    let all = trust_of(&dirs, &user_refs);
    let mut creator = devices.remove(0);
    let last = devices.pop().unwrap();
    let group = creator.client.create_group().unwrap();
    let (mut largest_commit, mut largest_welcome) = (0, 0);
    let mut member: Option<Device> = None;
    let mut rest = devices;
    while !rest.is_empty() {
        let take = rest.len().min(64);
        let mut batch: Vec<Device> = rest.drain(..take).collect();
        let mut targets: Vec<&mut Device> = batch.iter_mut().collect();
        let out = add(&mut creator, &group, &dirs, &pins_json, &mut targets);
        let commit = out["commit"].as_str().unwrap();
        let welcome = out["welcome"].as_str().unwrap();
        largest_commit = largest_commit.max(unb64(commit).len());
        largest_welcome = largest_welcome.max(unb64(welcome).len());
        match member.as_mut() {
            Some(m) => {
                apply(m, &out, &all);
            }
            None => {
                let mut first = batch.swap_remove(0);
                let r = roster(&creator, &group);
                join(&mut first, welcome, &r, &all);
                member = Some(first);
            }
        }
    }
    let mut member = member.unwrap();
    let mut last = last;
    let entry = Value::Array(vec![last.key_package_entry()]).to_string();
    let dirs_json = Value::Array(dirs).to_string();
    let (out, add_one_ms) = time(clock, || {
        let o = creator
            .client
            .add_devices(&group, &entry, &dirs_json, &pins_json, NOW)
            .unwrap();
        creator.client.merge_pending_commit(&group).unwrap();
        o
    });
    let out: Value = serde_json::from_str(&out).unwrap();
    let commit = out["commit"].as_str().unwrap();
    let welcome = out["welcome"].as_str().unwrap();
    let (_, process_one_ms) = time(clock, || apply(&mut member, &out, &all));
    let r = roster(&creator, &group);
    join(&mut last, welcome, &r, &all);
    let leaves = serde_json::from_str::<Vec<Value>>(&member.client.members(&group).unwrap())
        .unwrap()
        .len();
    MaxGroup {
        leaves,
        largest_commit: largest_commit.max(unb64(commit).len()),
        largest_welcome: largest_welcome.max(unb64(welcome).len()),
        last_commit: unb64(commit).len(),
        last_welcome: unb64(welcome).len(),
        add_one_ms,
        process_one_ms,
    }
}
