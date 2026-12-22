// The browser check for any browser including Safari: loads the bound
// sn-mls module, runs a round trip through every function the web client uses, then times the
// calls of PERFORMANCE P13. Results go to #output; the last line is "DONE ok" or "DONE failed".
import init, * as mls from '../../web/static/wasm/sn_mls.js';

const out = document.getElementById('output');
const lines = [];
const say = (line) => {
	lines.push(line);
	out.textContent = lines.join('\n');
	console.log(line);
};
const check = (cond, what) => {
	if (!cond) throw new Error(`check failed: ${what}`);
};
const enc = (bytes) => btoa(String.fromCharCode(...bytes));
const dec = (text) => Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
const json = JSON.parse;
const NOW = 1_800_000_000_000n;
const DAY = 86_400_000n;

function user(id) {
	const identity = json(mls.generate_identity());
	return { id: String(id), seed: dec(identity.seed), public: dec(identity.public) };
}

function device(u, deviceId) {
	const keypair = mls.generate_signature_keypair();
	const key = mls.signature_public_key(keypair);
	const id = String(deviceId);
	const issued = NOW - DAY;
	const expires = NOW + 13n * DAY;
	const cert = mls.sign_device_certificate(u.seed, u.id, id, key, issued, expires);
	return { user: u.id, id, key, cert, issued, expires, client: mls.MlsClient.create(keypair, u.id, id) };
}

const directory = (u, devices) => ({
	user_id: u.id,
	identity_key: enc(u.public),
	identity_seq: 1,
	prev_identity_key: null,
	rotation_signature: null,
	rotation_due: false,
	identity_reset_at: null,
	devices: devices.map((d) => ({
		id: d.id,
		signature_key: enc(d.key),
		certificate: enc(d.cert),
		issued_at_ms: Number(d.issued),
		expires_at_ms: Number(d.expires)
	}))
});

const pins = (users) => JSON.stringify(Object.fromEntries(users.map((u) => [u.id, { identity_key: enc(u.public), seq: 1 }])));

function entry(d) {
	const [kp] = json(d.client.new_key_packages(1));
	return { user_id: d.user, device_id: d.id, key_package: kp };
}

function add(adder, group, targets, users) {
	const out = json(
		adder.client.add_devices(
			group,
			JSON.stringify(targets.map(entry)),
			JSON.stringify(users.map((u, i) => directory(u, [targets[i]]))),
			pins(users),
			NOW
		)
	);
	adder.client.merge_pending_commit(group);
	return out;
}

function roundtrip() {
	const alice = user(1);
	const bob = user(2);
	const recovery = mls.recovery_key_parse(mls.recovery_key_generate());
	const salt = crypto.getRandomValues(new Uint8Array(16));
	const escrow = mls.seal_identity_escrow(alice.seed, recovery, salt);
	check(escrow.length === 48, 'escrow is 48 bytes');
	check(enc(mls.open_identity_escrow(escrow, recovery, salt)) === enc(alice.seed), 'escrow opens');
	const a = device(alice, 10);
	const b = device(bob, 20);
	check(mls.verify_device_certificate(bob.public, '2', '20', b.key, b.issued, b.expires, b.cert, NOW), 'certificate verifies');
	check(!mls.verify_device_certificate(bob.public, '2', '20', b.key, b.issued, b.expires, b.cert, NOW + 14n * DAY), 'expired certificate refused');
	const group = a.client.create_group();
	const commit = add(a, group, [b], [bob]);
	const joined = json(b.client.join(commit.welcome));
	check(joined.epoch === 1 && joined.members.length === 2, 'joined at epoch 1 with two members');
	const m = json(a.client.encrypt(group, new TextEncoder().encode('hello from the browser')));
	const got = json(b.client.process(m.mls_message));
	check(new TextDecoder().decode(dec(got.plaintext)) === 'hello from the browser', 'message decrypts');
	let replay = false;
	try {
		b.client.process(m.mls_message);
	} catch {
		replay = true;
	}
	check(replay, 'a replay is refused');
	const b2 = mls.MlsClient.load(b.client.save());
	const m2 = json(a.client.encrypt(group, new Uint8Array([1, 2, 3])));
	check(enc(dec(json(b2.process(m2.mls_message)).plaintext)) === enc(new Uint8Array([1, 2, 3])), 'saved state decrypts');
	const key = mls.stream_random_key();
	const plain = crypto.getRandomValues(new Uint8Array(65536)).slice();
	const big = new Uint8Array(3 * 65536 + 5);
	big.set(plain, 0);
	const sealed = mls.stream_seal(key, big);
	check(mls.stream_open(key, sealed).length === big.length, 'stream opens');
	let cut = false;
	try {
		mls.stream_open(key, sealed.slice(0, sealed.length - 1));
	} catch {
		cut = true;
	}
	check(cut, 'a cut stream is refused');
	say('round trip: ok');
}

let wasm = null;
const memoryMiB = () => (wasm.memory.buffer.byteLength / 1048576).toFixed(1);
const heapMiB = () => (performance.memory ? (performance.memory.usedJSHeapSize / 1048576).toFixed(1) : 'n/a');

// 100 MiB sealed and opened through the chunked classes, then through the whole buffer
// functions; the module's memory only grows, so the order matters and is fixed.
function streamMemory() {
	const piece = new Uint8Array(65536).fill(0x5a);
	say(`memory before STREAM: wasm ${memoryMiB()} MiB, JS heap ${heapMiB()} MiB`);
	let key = mls.stream_random_key();
	const sealer = new mls.StreamSealer(key);
	const opener = new mls.StreamOpener(key);
	let opened = 0;
	let t = performance.now();
	for (let i = 0; i < 100 * 16 - 1; i++) opened += opener.update(sealer.update(piece)).length;
	opened += opener.update(sealer.finish(piece)).length;
	opened += opener.finish(new Uint8Array(0)).length;
	check(opened === 100 << 20, 'chunked stream opens to 100 MiB');
	say(`stream 100 MiB chunked (seal and open): ${(performance.now() - t).toFixed(0)} ms, wasm ${memoryMiB()} MiB, JS heap ${heapMiB()} MiB`);
	key = mls.stream_random_key();
	t = performance.now();
	let plain = new Uint8Array(100 << 20).fill(0x5a);
	let sealed = mls.stream_seal(key, plain);
	plain = null;
	const back = mls.stream_open(key, sealed);
	check(back.length === 100 << 20, 'whole stream opens to 100 MiB');
	sealed = null;
	say(`stream 100 MiB whole buffers (seal and open): ${(performance.now() - t).toFixed(0)} ms, wasm ${memoryMiB()} MiB, JS heap ${heapMiB()} MiB`);
}

function stats(name, ms) {
	const sorted = [...ms].sort((x, y) => x - y);
	const at = (p) => sorted[Math.min(sorted.length, Math.max(1, Math.ceil((p / 100) * sorted.length))) - 1];
	say(`${name.padEnd(44)} runs ${String(ms.length).padStart(3)}  p50 ${at(50).toFixed(3).padStart(9)} ms  p99 ${at(99).toFixed(3).padStart(9)} ms`);
}

function timed(f) {
	const t = performance.now();
	const r = f();
	return [r, performance.now() - t];
}

function commitTimes(size, runs) {
	const base = 100_000 + size * 1000;
	const creatorUser = user(base);
	const creator = device(creatorUser, base * 10);
	const group = creator.client.create_group();
	const users = Array.from({ length: size - 1 }, (_, i) => user(base + 1 + i));
	const devices = users.map((u) => device(u, Number(u.id) * 10));
	const first = add(creator, group, devices, users);
	const member = devices[0];
	member.client.join(first.welcome);
	const ms = [];
	for (let i = 0; i < runs; i++) {
		const u = user(base + 900 + i);
		const d = device(u, (base + 900 + i) * 10);
		const out = add(creator, group, [d], [u]);
		ms.push(timed(() => member.client.process(out.commit))[1]);
		const removal = json(creator.client.remove_devices(group, JSON.stringify([{ user_id: d.user, device_id: d.id }])));
		creator.client.merge_pending_commit(group);
		ms.push(timed(() => member.client.process(removal.commit))[1]);
	}
	return ms;
}

function timings(runs) {
	const create = [];
	const packages = [];
	for (let i = 0; i < 20; i++) {
		const keypair = mls.generate_signature_keypair();
		const [client, t] = timed(() => mls.MlsClient.create(keypair, String(1 + i), '1'));
		create.push(t);
		packages.push(timed(() => client.new_key_packages(100))[1]);
	}
	stats('create client', create);
	stats('generate 100 key packages', packages);
	const alice = user(7);
	const bob = user(8);
	const a = device(alice, 70);
	const b = device(bob, 80);
	const dirs = JSON.stringify([directory(bob, [b])]);
	const pinsJson = pins([bob]);
	const kib = new Uint8Array(1024).fill(0x61);
	const g = [], ad = [], en = [], total = [], de = [];
	for (let i = 0; i < runs; i++) {
		const packagesJson = JSON.stringify([entry(b)]);
		const [group, t1] = timed(() => a.client.create_group());
		const [commit, t2] = timed(() => {
			const o = a.client.add_devices(group, packagesJson, dirs, pinsJson, NOW);
			a.client.merge_pending_commit(group);
			return json(o);
		});
		const [message, t3] = timed(() => json(a.client.encrypt(group, kib)));
		g.push(t1);
		ad.push(t2);
		en.push(t3);
		total.push(t1 + t2 + t3);
		b.client.join(commit.welcome);
		de.push(timed(() => b.client.process(message.mls_message))[1]);
	}
	stats('create group', g);
	stats('add a device (commit, welcome, merge)', ad);
	stats('encrypt 1 KiB', en);
	stats('P13 create+add+encrypt (target p99 50 ms)', total);
	stats('P13 process 1 KiB (target p99 5 ms)', de);
	stats('process a commit, 2 member group', commitTimes(2, 20));
	stats('process a commit, 50 member group', commitTimes(50, 20));
	const ten = new Uint8Array(10 << 20).fill(0x5a);
	stats('stream encrypt 10 MiB', Array.from({ length: 5 }, () => timed(() => mls.stream_seal(mls.stream_random_key(), ten))[1]));
}

try {
	say(navigator.userAgent);
	const t0 = performance.now();
	wasm = await init();
	say(`init (compile and instantiate): ${(performance.now() - t0).toFixed(1)} ms`);
	const [, first] = timed(roundtrip);
	say(`round trip, first call: ${first.toFixed(1)} ms`);
	const [, second] = timed(roundtrip);
	say(`round trip, second call: ${second.toFixed(1)} ms`);
	timings(100);
	streamMemory();
	say('DONE ok');
} catch (e) {
	say(`error: ${e && e.stack ? e.stack : e}`);
	say('DONE failed');
}
