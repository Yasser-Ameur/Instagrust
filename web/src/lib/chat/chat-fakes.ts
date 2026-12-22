// Test stand ins for the chat modules, in Node: a fake sn-mls module (the identity fake plus the
// calls of ./mls.ts, signed with Node's own Ed25519 so a certificate check is independent of the
// code that made it) and a faked server for the device, directory and key package routes of
// DESIGN 4.2.12, with the server's own checks (DECISIONS Revisions 43 and 47). The identity routes
// come from the chat fake server, which this one wraps.
import { createHash } from 'node:crypto';
import { vi } from 'vitest';
import { FakeServer, refusal, type Answer } from '#lib/identity/fake-server.ts';
import {
	fakeModule,
	keyPair,
	publicOf,
	verifyCertificate,
	verifyRotation
} from '#lib/identity/fake-mls.ts';
import type { OwnDevice } from '#lib/api/types.ts';
import { unpackState } from './applied.ts';
import {
	fromBase64,
	toBase64,
	type ChatClient,
	type ChatModule,
	type Dev,
	type Member
} from './mls.ts';

const b64 = toBase64;

function xorKey(recoveryKey: Uint8Array): Uint8Array {
	return new Uint8Array(createHash('sha256').update(recoveryKey).update('escrow').digest());
}

// The fake escrow: the seed masked by the recovery key, then a 16 byte tag over both. Opening
// with another key fails as the real escrow's tag does.
export function sealEscrow(seed: Uint8Array, recoveryKey: Uint8Array): Uint8Array {
	const mask = xorKey(recoveryKey);
	const body = seed.map((b, i) => b ^ mask[i]);
	const tag = createHash('sha256').update(seed).update(recoveryKey).digest().subarray(0, 16);
	return new Uint8Array([...body, ...tag]);
}

type FakeGroup = {
	epoch: number;
	members: Member[];
	pending: { nonce: string; added: Dev[]; removed: Dev[] } | null;
	own: string[];
	// The epoch this device joined at: nothing older can be decrypted.
	joined?: number;
	// The messages this device already read: the real module deletes a message's key when it has
	// read it, so a second read of the same message fails (forward secrecy).
	read?: string[];
};
export type FakeClientState = {
	user: string;
	device: string;
	keypair: string;
	made: string[];
	groups?: Record<string, FakeGroup>;
	high?: Record<string, number>;
};

type Directories = {
	user_id: string;
	identity_key: string;
	rotation_due: boolean;
	devices: { id: string }[];
}[];
type PinSet = Record<string, { identity_key: string; seq: number }>;

const enc = new TextEncoder();
const dec = new TextDecoder();
const wire = (o: unknown) => b64(enc.encode(JSON.stringify(o)));
export const unwire = (s: string): Record<string, unknown> =>
	JSON.parse(dec.decode(fromBase64(s))) as Record<string, unknown>;
const nonce = () => b64(crypto.getRandomValues(new Uint8Array(9)));
const same = (a: string[], b: string[]) =>
	JSON.stringify([...a].sort()) === JSON.stringify([...b].sort());

// A stand in for the sn-mls MlsClient with the same contract: the checks, the error prefixes and the
// results of DESIGN 4.2.14, over plain JSON "messages" instead of MLS. It proves the web code's
// handling of each result, never the cryptography (real_module.test.ts runs the real module).
class FakeClient implements ChatClient {
	state: FakeClientState;
	constructor(state: FakeClientState) {
		this.state = { ...state, groups: state.groups ?? {}, high: state.high ?? {} };
	}
	private get me(): Dev {
		return { user_id: this.state.user, device_id: this.state.device };
	}
	private g(id: string): FakeGroup {
		const g = this.state.groups![id];
		if (!g) throw new Error('unknown group');
		return g;
	}
	new_key_packages(count: number): string {
		const out: string[] = [];
		for (let i = 0; i < count; i++) {
			const id = b64(crypto.getRandomValues(new Uint8Array(24)));
			this.state.made.push(id);
			out.push(id);
		}
		return JSON.stringify(out);
	}
	new_last_resort_key_package(): string {
		const id = b64(crypto.getRandomValues(new Uint8Array(24)));
		this.state.made.push(id);
		// As the real module: a JSON string, so the quotes are part of the answer.
		return JSON.stringify(id);
	}
	save(): Uint8Array {
		return enc.encode(JSON.stringify(this.state));
	}
	create_group(): string {
		const id = b64(crypto.getRandomValues(new Uint8Array(16)));
		this.state.groups![id] = {
			epoch: 0,
			members: [{ ...this.me, signature_key: 'self' }],
			pending: null,
			own: []
		};
		return id;
	}
	// The checks of add_devices on one device: a pin that equals the directory's key, no rotation
	// due, and a certificate in the directory.
	private check(dev: Dev, dirs: Directories, pins: PinSet): void {
		const dir = dirs.find((d) => d.user_id === dev.user_id);
		const pin = pins[dev.user_id];
		if (!dir || !pin) throw new Error('untrusted: no directory or no pin');
		if (pin.identity_key !== dir.identity_key) throw new Error('untrusted: the pin differs');
		if (dir.rotation_due) throw new Error('untrusted: rotation due');
		if (!dir.devices.some((d) => d.id === dev.device_id))
			throw new Error('untrusted: no certificate');
	}
	private commit(
		id: string,
		added: Dev[],
		removed: Dev[],
		withWelcome: boolean,
		members: (g: FakeGroup) => Member[]
	): string {
		const g = this.g(id);
		if (g.pending) throw new Error('state: a commit is pending');
		const n = nonce();
		g.pending = { nonce: n, added, removed };
		const after = members(g);
		const commit = wire({ k: 'commit', g: id, e: g.epoch, from: this.me, n, added, removed });
		const welcome = withWelcome
			? wire({ k: 'welcome', g: id, e: g.epoch + 1, members: after, to: added })
			: null;
		return JSON.stringify({ commit, welcome, epoch: g.epoch, added, removed });
	}
	private after(g: FakeGroup, added: Dev[], removed: Dev[]): Member[] {
		const gone = new Set(removed.map((d) => d.device_id));
		return [
			...g.members.filter((m) => !gone.has(m.device_id)),
			...added.map((d) => ({ ...d, signature_key: 'leaf' }))
		];
	}
	add_devices(id: string, kps: string, dirs: string, pins: string): string {
		const added = (JSON.parse(kps) as Dev[]).map((k) => ({
			user_id: k.user_id,
			device_id: k.device_id
		}));
		for (const d of added) this.check(d, JSON.parse(dirs), JSON.parse(pins));
		return this.commit(id, added, [], true, (g) => this.after(g, added, []));
	}
	remove_devices(id: string, devices: string): string {
		const removed = JSON.parse(devices) as Dev[];
		return this.commit(id, [], removed, false, (g) => this.after(g, [], removed));
	}
	readd_device(id: string, device: string, _kp: string, dirs: string, pins: string): string {
		const dev = JSON.parse(device) as Dev;
		this.check(dev, JSON.parse(dirs), JSON.parse(pins));
		return this.commit(id, [dev], [dev], true, (g) => this.after(g, [dev], [dev]));
	}
	self_update(id: string): string {
		return this.commit(id, [], [], false, (g) => g.members);
	}
	private apply(g: FakeGroup, added: Dev[], removed: Dev[]): void {
		g.members = this.after(g, added, removed);
		g.epoch += 1;
	}
	merge_pending_commit(id: string): void {
		const g = this.g(id);
		if (!g.pending) throw new Error('state: nothing is pending');
		this.apply(g, g.pending.added, g.pending.removed);
		g.own.push(g.pending.nonce);
		g.pending = null;
	}
	clear_pending_commit(id: string): void {
		this.g(id).pending = null;
	}
	join(
		welcome: string,
		gid: string,
		epoch: string,
		devices: string,
		added: string,
		dirs: string,
		pins: string
	): string {
		const w = unwire(welcome) as { g: string; e: number; members: Member[] };
		if (!/^(0|[1-9]\d*)$/.test(epoch)) throw new Error('input: epoch');
		const expected = JSON.parse(devices) as string[];
		const addedIds = JSON.parse(added) as string[];
		if (!addedIds.includes(this.state.device) || !addedIds.every((a) => expected.includes(a)))
			throw new Error('input: added devices');
		if (w.g !== gid) throw new Error('untrusted: another group');
		if (String(w.e) !== epoch) throw new Error('untrusted: another epoch');
		if (
			!same(
				w.members.map((m) => m.device_id),
				expected
			)
		)
			throw new Error('untrusted: another roster');
		if (w.e <= (this.state.high![gid] ?? -1)) throw new Error('untrusted: an old epoch');
		const d = JSON.parse(dirs) as Directories;
		const p = JSON.parse(pins) as PinSet;
		for (const m of w.members) {
			const dir = d.find((x) => x.user_id === m.user_id);
			if (!dir || !p[m.user_id] || p[m.user_id].identity_key !== dir.identity_key)
				throw new Error('untrusted: a member without directory or pin');
		}
		this.state.groups![gid] = {
			epoch: w.e,
			members: w.members,
			pending: null,
			own: [],
			joined: w.e
		};
		this.state.high![gid] = w.e;
		return JSON.stringify({ group_id: gid, epoch: w.e, members: w.members });
	}
	forget_group(id: string): void {
		const g = this.g(id);
		this.state.high![id] = Math.max(this.state.high![id] ?? 0, g.epoch);
		delete this.state.groups![id];
	}
	encrypt(id: string, plaintext: Uint8Array): string {
		const g = this.g(id);
		return JSON.stringify({
			mls_message: wire({
				k: 'app',
				g: id,
				e: g.epoch,
				from: this.me,
				n: nonce(),
				pt: b64(plaintext)
			}),
			epoch: g.epoch
		});
	}
	process(msg: string, adds: string, removes: string, dirs: string, pins: string): string {
		let parsed: Record<string, unknown>;
		// As the real module: text that is not base64 is input, valid base64 that is no MLS
		// message is a codec failure.
		if (msg.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(msg))
			throw new Error('input: the message is not base64');
		try {
			parsed = unwire(msg);
		} catch {
			throw new Error('codec: mls_message: EndOfStream');
		}
		const m = parsed as {
			k: string;
			g: string;
			e: number;
			from: Dev;
			n: string;
			pt?: string;
			added?: Dev[];
			removed?: Dev[];
		};
		if (!m || typeof m.k !== 'string') throw new Error('codec: mls_message: not a message');
		const g = this.g(m.g);
		const mine = m.from.device_id === this.state.device;
		if (m.k === 'prop') throw new Error('not accepted: a proposal');
		if (m.k === 'app') {
			if (mine) return JSON.stringify({ kind: 'own', group_id: m.g, epoch: m.e });
			if (m.e < (g.joined ?? 0)) throw new Error('state: sent before this device joined');
			if (m.e > g.epoch || m.e < g.epoch - 2) throw new Error('state: epoch out of range');
			if (g.read?.includes(m.n))
				throw new Error(
					'state: processing: The requested secret was deleted to preserve forward secrecy.'
				);
			g.read = [...(g.read ?? []), m.n].slice(-200);
			return JSON.stringify({ kind: 'application', sender: m.from, plaintext: m.pt });
		}
		if (mine && (g.own.includes(m.n) || g.pending?.nonce === m.n))
			return JSON.stringify({ kind: 'own', group_id: m.g, epoch: g.epoch });
		const declaredAdds = JSON.parse(adds) as string[];
		const declaredRemoves = JSON.parse(removes) as string[];
		const d = JSON.parse(dirs) as Directories;
		for (const id of declaredAdds)
			if (
				!d.some((x) => x.devices.some((v) => v.id === id)) ||
				!JSON.parse(pins)[d.find((x) => x.devices.some((v) => v.id === id))!.user_id]
			)
				throw new Error('input: a declared add has no directory or pin');
		if (m.e !== g.epoch) throw new Error('state: the commit is for another epoch');
		const a = m.added ?? [];
		const r = m.removed ?? [];
		if (
			!same(
				a.map((x) => x.device_id),
				declaredAdds
			) ||
			!same(
				r.map((x) => x.device_id),
				declaredRemoves
			)
		)
			throw new Error('untrusted: the commit differs from what was declared');
		for (const dev of a) this.check(dev, d, JSON.parse(pins));
		if (r.some((x) => x.device_id === this.state.device)) {
			this.forget_group(m.g);
			return JSON.stringify({ kind: 'evicted', group_id: m.g, epoch: m.e + 1 });
		}
		this.apply(g, a, r);
		g.pending = null;
		return JSON.stringify({
			kind: 'commit',
			group_id: m.g,
			epoch: g.epoch,
			added: a.map((x) => ({ ...x, signature_key: 'leaf' })),
			removed: []
		});
	}
	members(id: string): string {
		return JSON.stringify(this.g(id).members);
	}
	epoch(id: string): bigint {
		return BigInt(this.g(id).epoch);
	}
	security_code(id: string, a: string, b: string, dirs: string, pins: string): string {
		const g = this.g(id);
		const p = JSON.parse(pins) as PinSet;
		const d = JSON.parse(dirs) as Directories;
		for (const u of [a, b]) {
			if (!p[u]) throw new Error('untrusted: no pin');
			const dir = d.find((x) => x.user_id === u);
			if (!dir || dir.identity_key !== p[u].identity_key) throw new Error('untrusted: another key');
			if (!g.members.some((x) => x.user_id === u)) throw new Error('untrusted: not a member');
		}
		const [lo, hi] = a < b ? [a, b] : [b, a];
		const h = createHash('sha256')
			.update(`${lo}${p[lo].identity_key}${hi}${p[hi].identity_key}`)
			.digest();
		let out = '';
		for (let i = 0; i < 12; i++) out += String(h.readUIntBE(i, 4) % 100000).padStart(5, '0');
		return out;
	}
}

export function clientState(bytes: Uint8Array): FakeClientState {
	return JSON.parse(new TextDecoder().decode(unpackState(bytes).state)) as FakeClientState;
}

export function chatFakeModule(): ChatModule {
	const base = fakeModule();
	return {
		...base,
		open_identity_escrow(escrow, recoveryKey) {
			if (escrow.length !== 48) throw new Error('escrow length');
			const mask = xorKey(recoveryKey);
			const seed = escrow.slice(0, 32).map((b, i) => b ^ mask[i]);
			const tag = createHash('sha256').update(seed).update(recoveryKey).digest().subarray(0, 16);
			if (!tag.every((b, i) => b === escrow[32 + i])) throw new Error('the escrow did not open');
			return seed;
		},
		verify_device_certificate(
			identityKey,
			userId,
			deviceId,
			signatureKey,
			issued,
			expires,
			cert,
			now
		) {
			if (expires - issued > 14n * 86_400_000n || now < issued || now > expires) return false;
			return verifyCertificate(
				identityKey,
				userId,
				deviceId,
				signatureKey,
				Number(issued),
				Number(expires),
				cert
			);
		},
		generate_signature_keypair() {
			return keyPair().seed;
		},
		signature_public_key(keypair) {
			return publicOf(keypair);
		},
		update_pins(directoriesJson, pinsJson) {
			const dirs = JSON.parse(directoriesJson) as {
				user_id: string;
				identity_key: string;
				identity_seq: number;
				prev_identity_key: string | null;
				rotation_signature: string | null;
				identity_reset_at: string | null;
			}[];
			const pins = JSON.parse(pinsJson) as Record<string, { identity_key: string; seq: number }>;
			const changed: { user_id: string; kind: string }[] = [];
			const seen = new Map<string, Set<string>>();
			for (const d of dirs) {
				const keys = seen.get(d.user_id) ?? new Set<string>();
				keys.add(d.identity_key);
				seen.set(d.user_id, keys);
			}
			for (const d of dirs) {
				const pin = pins[d.user_id];
				if (!pin) {
					if ((seen.get(d.user_id)?.size ?? 0) === 1)
						pins[d.user_id] = { identity_key: d.identity_key, seq: d.identity_seq };
					else changed.push({ user_id: d.user_id, kind: 'unexplained' });
					continue;
				}
				if (d.identity_key === pin.identity_key) continue;
				const rotated =
					d.prev_identity_key === pin.identity_key &&
					d.rotation_signature !== null &&
					d.identity_seq === pin.seq + 1 &&
					verifyRotation(
						fromBase64(pin.identity_key),
						d.user_id,
						d.identity_seq,
						fromBase64(d.identity_key),
						fromBase64(d.rotation_signature)
					);
				if (rotated) {
					pins[d.user_id] = { identity_key: d.identity_key, seq: d.identity_seq };
					changed.push({ user_id: d.user_id, kind: 'rotated' });
				} else
					changed.push({ user_id: d.user_id, kind: d.identity_reset_at ? 'reset' : 'unexplained' });
			}
			return JSON.stringify({ pins, changed });
		},
		MlsClient: {
			create(keypair, user, device) {
				return new FakeClient({ user, device, keypair: b64(keypair), made: [] });
			},
			load(state) {
				return new FakeClient(clientState(state));
			}
		}
	};
}

type Row = OwnDevice;

// The faked server. One session, bound to the device it registers. `directory` is what
// GET /users/{id}/devices answers for the user.
export class ChatServer {
	readonly base: FakeServer;
	devices: Row[] = [];
	sessionDevice: string | null = null;
	rotationDue = false;
	// Fields the directory answer is made to say instead of the truth, as a hostile server would.
	directoryOverride: Record<string, unknown> | null = null;
	// What the directory serves after a rotation: the key it replaced and the signature on it.
	prevKey: string | null = null;
	rotationSignature: string | null = null;
	oneTime = 0;
	hasLastResort = false;
	uploads: { key_packages: string[]; last_resort: string | null }[] = [];
	requests: { method: string; url: string; body: unknown }[] = [];
	private next = 1;
	// Called before each request is answered, to interleave another tab.
	beforeAnswer: ((method: string, path: string) => Promise<void>) | null = null;
	now = () => Date.now();

	constructor(
		readonly identitySeed: Uint8Array,
		seq = 1,
		user = '7310000000000001'
	) {
		this.base = new FakeServer(b64(publicOf(identitySeed)), seq, user);
		this.base.rotate = (body: never) => this.land(body);
		this.base.devices = { status: 200, body: [] };
	}

	get user(): string {
		return this.base.user;
	}

	get seq(): number {
		return this.base.seq;
	}

	get key(): string {
		return this.base.key;
	}

	private land(body: {
		new_seq: number;
		certificates: {
			device_id: string;
			issued_at_ms: number;
			expires_at_ms: number;
			certificate: string;
		}[];
		new_identity: { identity_key: string };
	}): Answer {
		if (!this.sessionDevice) return refusal(404, 'not_found');
		const before = this.base.key;
		const result = this.base.land(body as never);
		if (result.status !== 204) return result;
		this.prevKey = before;
		this.rotationSignature = (body as { rotation_signature?: string }).rotation_signature ?? null;
		const certified = new Set(body.certificates.map((c) => c.device_id));
		for (const d of this.devices) {
			if (d.state !== 'active') continue;
			const c = body.certificates.find((x) => x.device_id === d.id);
			if (!c) d.state = 'revoked';
			else {
				d.certificate = c.certificate;
				d.issued_at_ms = c.issued_at_ms;
				d.expires_at_ms = c.expires_at_ms;
			}
		}
		void certified;
		this.rotationDue = false;
		return result;
	}

	install(): void {
		this.base.install();
		const baseFetch = globalThis.fetch;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const method = init?.method ?? 'GET';
			const path = input.replace(/^\/api\/v1/, '');
			const body = typeof init?.body === 'string' ? JSON.parse(init.body) : undefined;
			const mine =
				path === '/me/devices' ||
				path.startsWith('/devices') ||
				path.startsWith('/me/devices/') ||
				/^\/users\/[^/]+\/devices$/.test(path);
			if (!mine) return baseFetch(input, init);
			this.requests.push({ method, url: input, body });
			await this.beforeAnswer?.(method, path);
			const a = this.route(method, path, body);
			return new Response(
				a.status === 204 || a.body === undefined ? null : JSON.stringify(a.body),
				{
					status: a.status,
					headers: { 'Content-Type': 'application/json' }
				}
			);
		});
	}

	count(method: string, path: string): number {
		return this.requests.filter((r) => r.method === method && r.url === '/api/v1' + path).length;
	}

	private route(method: string, path: string, body: Record<string, unknown> | undefined): Answer {
		let m: RegExpMatchArray | null;
		if (method === 'GET' && path === '/me/devices') return { status: 200, body: this.devices };
		if (method === 'POST' && path === '/devices') return this.register(body!);
		if (method === 'PUT' && (m = path.match(/^\/devices\/(\d+)\/certificate$/)))
			return this.certify(m[1], body!);
		if (method === 'DELETE' && (m = path.match(/^\/me\/devices\/(\d+)$/)))
			return this.revoke(m[1], body);
		if (method === 'GET' && (m = path.match(/^\/users\/(\d+)\/devices$/)))
			return this.directory(m[1]);
		if (method === 'POST' && (m = path.match(/^\/devices\/(\d+)\/key-packages$/)))
			return this.upload(m[1], body!);
		if (method === 'GET' && (m = path.match(/^\/devices\/(\d+)\/key-packages\/count$/)))
			return this.countOf(m[1]);
		return refusal(404, 'not_found');
	}

	private register(body: Record<string, unknown>): Answer {
		if (this.sessionDevice) return refusal(409, 'conflict', { device_id: this.sessionDevice });
		const key = body.signature_key as string;
		if (this.devices.some((d) => d.signature_key === key)) return refusal(422, 'validation_failed');
		const id = String(9_000_000_000_000_000 + this.next++);
		const row: Row = {
			id,
			name: body.name as string,
			signature_key: key,
			certificate: null,
			issued_at_ms: null,
			expires_at_ms: null,
			created_at: new Date(this.now()).toISOString(),
			state: 'pending'
		};
		this.devices.push(row);
		this.sessionDevice = id;
		return { status: 201, body: row };
	}

	private certify(id: string, body: Record<string, unknown>): Answer {
		const row = this.devices.find((d) => d.id === id);
		if (!row || row.state === 'revoked') return refusal(404, 'not_found');
		if (id !== this.sessionDevice && !body.password) return refusal(403, 'step_up_required');
		if (body.identity_seq !== this.seq) return refusal(409, 'conflict', { identity_seq: this.seq });
		if (this.rotationDue) return refusal(409, 'conflict', { rotation_due: true });
		const issued = body.issued_at_ms as number;
		const expires = body.expires_at_ms as number;
		if (expires - issued > 14 * 86_400_000 || expires < this.now() || issued > this.now() + 300_000)
			return refusal(422, 'validation_failed');
		if (row.issued_at_ms !== null && issued <= row.issued_at_ms) return refusal(409, 'conflict');
		const ok = verifyCertificate(
			fromBase64(this.key),
			this.user,
			id,
			fromBase64(row.signature_key),
			issued,
			expires,
			fromBase64(body.certificate as string)
		);
		if (!ok) return refusal(422, 'validation_failed');
		row.certificate = body.certificate as string;
		row.issued_at_ms = issued;
		row.expires_at_ms = expires;
		row.state = 'active';
		return { status: 200, body: row };
	}

	private revoke(id: string, body: Record<string, unknown> | undefined): Answer {
		const row = this.devices.find((d) => d.id === id);
		if (!row) return refusal(404, 'not_found');
		if (id !== this.sessionDevice && !body?.password) return refusal(403, 'step_up_required');
		if (row.state !== 'revoked') {
			row.state = 'revoked';
			this.rotationDue = true;
		}
		return { status: 204 };
	}

	directory(user: string): Answer {
		if (user !== this.user) return refusal(404, 'not_found');
		const active = this.devices.filter((d) => d.state === 'active');
		if (active.length === 0) return refusal(404, 'not_found');
		return {
			status: 200,
			body: {
				user_id: user,
				identity_key: this.key,
				identity_seq: this.seq,
				prev_identity_key: this.prevKey,
				rotation_signature: this.rotationSignature,
				rotation_due: this.rotationDue,
				identity_reset_at: null,
				...this.directoryOverride,
				devices: active.map((d) => ({
					id: d.id,
					signature_key: d.signature_key,
					certificate: d.certificate,
					issued_at_ms: d.issued_at_ms,
					expires_at_ms: d.expires_at_ms
				}))
			}
		};
	}

	private upload(id: string, body: Record<string, unknown>): Answer {
		const row = this.devices.find((d) => d.id === id);
		if (!row || row.state !== 'active' || id !== this.sessionDevice)
			return refusal(404, 'not_found');
		const packages = body.key_packages as string[];
		if (packages.length === 0 || packages.length > 100) return refusal(422, 'validation_failed');
		if (this.oneTime + packages.length > 200)
			return refusal(409, 'conflict', { limit: 'key_packages', stored: this.oneTime });
		this.oneTime += packages.length;
		if (body.last_resort) this.hasLastResort = true;
		this.uploads.push({
			key_packages: packages,
			last_resort: (body.last_resort as string) ?? null
		});
		return { status: 204 };
	}

	private countOf(id: string): Answer {
		const row = this.devices.find((d) => d.id === id);
		if (!row || row.state !== 'active') return refusal(404, 'not_found');
		return { status: 200, body: { one_time: this.oneTime, has_last_resort: this.hasLastResort } };
	}

	// An active device with a certificate that has this many ms left.
	seedDevice(left: number, signatureKey = b64(keyPair().public)): Row {
		const id = String(9_000_000_000_000_000 + this.next++);
		const expires = this.now() + left;
		const issued = expires - 14 * 86_400_000;
		const row: Row = {
			id,
			name: 'Other phone',
			signature_key: signatureKey,
			certificate: 'AA==',
			issued_at_ms: issued,
			expires_at_ms: expires,
			created_at: new Date(issued).toISOString(),
			state: 'active'
		};
		this.devices.push(row);
		return row;
	}
}

// A browser with a signed in user whose seed is stored, a faked server holding that identity,
// and the fake module. Call `vi.unstubAllGlobals()` after each test.
export async function world(seq = 1, user = '7310000000000001') {
	const { FakeIndexedDB } = await import('#lib/identity/fake-indexeddb.ts');
	const { saveIdentitySeed } = await import('#lib/identity/store.ts');
	const idb = new FakeIndexedDB();
	vi.stubGlobal('indexedDB', idb);
	const seed = crypto.getRandomValues(new Uint8Array(32));
	await saveIdentitySeed(user, seed);
	const server = new ChatServer(seed, seq, user);
	server.install();
	const mod = chatFakeModule();
	return { idb, server, seed, mod, user, module: async () => mod };
}
