// Test stand ins for the link flow: the archive calls of the sn-mls module (the same layouts as
// DESIGN 4.10.9, sealed with Node's AES-256-GCM, so the web code is proven against the contract and
// never against the cryptography, which archive_real_module.test.ts runs), the upload, history and
// backup routes of DESIGN 4.4.3 with the rules of DECISIONS Revision 61, and a second browser that
// shares the one faked server. Call `vi.unstubAllGlobals()` after each test.
import {
	createCipheriv,
	createDecipheriv,
	createHash,
	createPrivateKey,
	createPublicKey,
	diffieHellman,
	sign as edSign,
	verify as edVerify,
	generateKeyPairSync,
	hkdfSync,
	randomBytes
} from 'node:crypto';
import { vi } from 'vitest';
import { FakeIndexedDB } from '#lib/identity/fake-indexeddb.ts';
import { refusal, type Answer } from '#lib/identity/fake-server.ts';
import type { ChatServer } from './chat-fakes.ts';
import { chatWorld, ALICE, type World } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { ensureDevice, unlockFromEscrow } from './device.ts';
import { openStore, type ChatStore } from './store.ts';
import { toBase64, fromBase64, type ChatModule } from './mls.ts';
import type { ArchiveModule } from './history.ts';

const b64 = toBase64;
const text = new TextDecoder();
const enc = new TextEncoder();

function derive(ikm: Uint8Array, salt: Uint8Array, info: string): Buffer {
	return Buffer.from(hkdfSync('sha256', ikm, salt, info, 32));
}

function seal(key: Buffer, plaintext: Uint8Array): Uint8Array {
	const iv = randomBytes(12);
	const cipher = createCipheriv('aes-256-gcm', key, iv);
	const body = Buffer.concat([cipher.update(plaintext), cipher.final()]);
	return new Uint8Array(Buffer.concat([iv, body, cipher.getAuthTag()]));
}

function open(key: Buffer, sealed: Uint8Array): Uint8Array {
	try {
		const iv = sealed.subarray(0, 12);
		const tag = sealed.subarray(sealed.length - 16);
		const decipher = createDecipheriv('aes-256-gcm', key, iv);
		decipher.setAuthTag(tag);
		return new Uint8Array(
			Buffer.concat([decipher.update(sealed.subarray(12, sealed.length - 16)), decipher.final()])
		);
	} catch {
		throw new Error('codec: the archive did not open');
	}
}

// archive::encode and decode: one JSON object a line, then {"end":true,"count":n}.
function encode(lines: string[]): Uint8Array {
	return enc.encode([...lines, JSON.stringify({ end: true, count: lines.length })].join('\n'));
}

function decode(bytes: Uint8Array): string[] {
	const all = text.decode(bytes).split('\n');
	const end = JSON.parse(all[all.length - 1]) as { end?: boolean; count?: number };
	if (end.end !== true || end.count !== all.length - 1) throw new Error('codec: no end line');
	return all.slice(0, -1);
}

// X25519 as the fake keys of a link: raw 32 byte keys, as the real module hands them out.
const PKCS8 = Buffer.from('302e020100300506032b656e04220420', 'hex');
const SPKI = Buffer.from('302a300506032b656e032100', 'hex');
const privateOf = (raw: Uint8Array) =>
	createPrivateKey({ key: Buffer.concat([PKCS8, raw]), format: 'der', type: 'pkcs8' });
const publicOf = (raw: Uint8Array) =>
	createPublicKey({ key: Buffer.concat([SPKI, raw]), format: 'der', type: 'spki' });

// What the real module binds into the HPKE info: both device ids and the origin.
const contextOf = (target: string, source: string, origin: string) =>
	enc.encode(`${target}|${source}|${origin}`);

// Ed25519 as the fake device keys: the key pair is the 32 byte seed then the 32 byte public key,
// as generate_signature_keypair hands it out.
const ED_PKCS8 = Buffer.from('302e020100300506032b657004220420', 'hex');
const ED_SPKI = Buffer.from('302a300506032b6570032100', 'hex');

// The bytes the new device signs (sn-mls archive::link_key_message): a tag, the device id and the
// origin each with a two byte length, then the link public key.
function linkKeyMessage(
	device: string,
	origin: string,
	expiresAt: bigint,
	linkPublic: Uint8Array
): Buffer {
	const field = (text: string) => {
		const bytes = Buffer.from(text);
		return Buffer.concat([Buffer.from([bytes.length >> 8, bytes.length & 255]), bytes]);
	};
	const expiry = Buffer.alloc(8);
	expiry.writeBigInt64BE(expiresAt);
	if (linkPublic.length !== 32) throw new Error('input: the link public key is not 32 bytes');
	return Buffer.concat([
		Buffer.from('sn link code v1'),
		field(device),
		field(origin),
		expiry,
		linkPublic
	]);
}

export function archiveFunctions(): Omit<ArchiveModule, keyof ChatModule> {
	return {
		archive_sign_link_key(keypair, device, origin, expiresAt, linkPublic) {
			const key = createPrivateKey({
				key: Buffer.concat([ED_PKCS8, keypair.subarray(0, 32)]),
				format: 'der',
				type: 'pkcs8'
			});
			return new Uint8Array(
				edSign(null, linkKeyMessage(device, origin, expiresAt, linkPublic), key)
			);
		},
		archive_verify_link_key(signatureKey, device, origin, expiresAt, linkPublic, signature) {
			try {
				const key = createPublicKey({
					key: Buffer.concat([ED_SPKI, signatureKey]),
					format: 'der',
					type: 'spki'
				});
				return edVerify(
					null,
					linkKeyMessage(device, origin, expiresAt, linkPublic),
					key,
					signature
				);
			} catch {
				return false;
			}
		},
		archive_new_backup_salt: () => new Uint8Array(randomBytes(16)),
		archive_new_link_keys() {
			const pair = generateKeyPairSync('x25519');
			const jwk = (k: typeof pair.privateKey) => k.export({ format: 'jwk' });
			const priv = Buffer.from(String(jwk(pair.privateKey).d), 'base64url');
			const pub = Buffer.from(String(jwk(pair.privateKey).x), 'base64url');
			return new Uint8Array(Buffer.concat([priv, pub]));
		},
		archive_seal_link_to(recipient, target, source, origin, seed, seq, pinsJson, messagesJson) {
			const first = JSON.stringify({
				kind: 'link',
				identity_seed: b64(seed),
				identity_seq: Number(seq),
				pins: JSON.parse(pinsJson)
			});
			const ephemeral = generateKeyPairSync('x25519');
			const ephPub = Buffer.from(
				String(ephemeral.privateKey.export({ format: 'jwk' }).x),
				'base64url'
			);
			const shared = diffieHellman({
				privateKey: ephemeral.privateKey,
				publicKey: publicOf(recipient)
			});
			const key = derive(shared, contextOf(target, source, origin), 'sn history v2');
			return new Uint8Array(
				Buffer.concat([
					Buffer.from([2]),
					ephPub,
					seal(key, encode([first, ...(JSON.parse(messagesJson) as string[])]))
				])
			);
		},
		archive_open_link_with(privateKey, target, source, origin, ciphertext) {
			if (ciphertext[0] !== 2) throw new Error('codec: not an archive sealed to a device key');
			const shared = diffieHellman({
				privateKey: privateOf(privateKey),
				publicKey: publicOf(ciphertext.subarray(1, 33))
			});
			const key = derive(shared, contextOf(target, source, origin), 'sn history v2');
			const lines = decode(open(key, ciphertext.subarray(33)));
			const first = JSON.parse(lines[0]) as Record<string, unknown>;
			if (first.kind !== 'link') throw new Error('codec: not a link archive');
			return JSON.stringify({
				identity_seed: first.identity_seed,
				identity_seq: first.identity_seq,
				pins: first.pins,
				messages: lines.slice(1)
			});
		},
		archive_backup_key: (recoveryKey) =>
			new Uint8Array(derive(recoveryKey, new Uint8Array(0), 'sn backup key v1')),
		archive_seal_backup(backupKey, salt, pinsJson, messagesJson) {
			const first = JSON.stringify({ kind: 'backup', pins: JSON.parse(pinsJson) });
			return seal(
				derive(backupKey, salt, 'sn backup v1'),
				encode([first, ...(JSON.parse(messagesJson) as string[])])
			);
		},
		archive_open_backup(backupKey, salt, ciphertext) {
			const lines = decode(open(derive(backupKey, salt, 'sn backup v1'), ciphertext));
			const first = JSON.parse(lines[0]) as Record<string, unknown>;
			if (first.kind !== 'backup') throw new Error('codec: not a backup');
			return JSON.stringify({ pins: first.pins, messages: lines.slice(1) });
		}
	};
}

export type Seen = {
	method: string;
	url: string;
	headers: Record<string, string>;
	// What the body was, as text (strings) or as bytes (blobs and buffers), so a test can search both.
	text: string;
	bytes: Uint8Array | null;
};

function headersOf(init?: RequestInit): Record<string, string> {
	const out: Record<string, string> = {};
	const h = init?.headers;
	if (!h) return out;
	if (h instanceof Headers) h.forEach((v, k) => (out[k.toLowerCase()] = v));
	else if (Array.isArray(h)) for (const [k, v] of h) out[k.toLowerCase()] = v;
	else for (const [k, v] of Object.entries(h)) out[k.toLowerCase()] = v;
	return out;
}

async function bodyBytes(body: unknown): Promise<Uint8Array | null> {
	if (body === null || body === undefined) return null;
	if (typeof body === 'string') return enc.encode(body);
	if (body instanceof Blob) return new Uint8Array(await body.arrayBuffer());
	if (body instanceof ArrayBuffer) return new Uint8Array(body);
	if (ArrayBuffer.isView(body))
		return new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
	return null;
}

type Backup = {
	device_id: string;
	blob: string;
	kdf_salt: string;
	format_version: number;
	updated_at: string;
};

// The upload, history and backup routes. Installed over the other fakes, so it sees every request
// of the page and records it whole.
export class LinkServer {
	seen: Seen[] = [];
	blobs = new Map<string, Uint8Array>();
	history = new Map<string, { source: string; blob: string }>();
	// The relay of the code comparison (Revision 77), one entry for each pending target.
	hellos = new Map<string, { source: string; nonceA: string; c: string; nonceB: string | null }>();
	// Hellos taken by each pending device in its life: the server allows five.
	helloCounts = new Map<string, number>();
	// Seconds the server asks the account to wait when its hour of hellos is used up:
	// null while the account has hellos left. The refusal has its own reason and a Retry-After.
	accountWaitS: number | null = null;
	backup: Backup | null = null;
	// The version the server holds for the backup (it counts it itself: Revision 77), and whether it refuses a salt of an earlier identity: a test sets them.
	backupVersion = 0;
	refuseOldIdentity = false;
	// As the real server: a PUT that lost to a newer version releases the upload it named.
	releaseRefused = false;
	private uploads = new Map<string, { purpose: string; bytes: Uint8Array }>();
	private next = 1;
	// A hook run before a route is answered: a test uses it to be the other tab.
	before: ((method: string, path: string) => Promise<void> | void) | null = null;

	constructor(readonly chat: ChatServer) {}

	install(): void {
		const prior = globalThis.fetch;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const method = init?.method ?? 'GET';
			const bytes = await bodyBytes(init?.body);
			this.seen.push({
				method,
				url: String(input),
				headers: headersOf(init),
				text: typeof init?.body === 'string' ? init.body : '',
				bytes
			});
			const path = String(input).replace(/^\/api\/v1/, '');
			await this.before?.(method, path);
			const mine =
				path.startsWith('/uploads') ||
				path.startsWith('/m/') ||
				/^\/devices\/\d+\/(history|link-hello|link-reveal)$/.test(path) ||
				path === '/me/backup';
			if (!mine) return prior(input, init);
			const headers = headersOf(init);
			const a = this.route(method, path, bytes, headers);
			if (a.status === 200 && a.body instanceof Uint8Array)
				return new Response(a.body as BodyInit, { status: 200 });
			return new Response(
				a.status === 204 || a.body === undefined ? null : JSON.stringify(a.body),
				{ status: a.status, headers: { 'Content-Type': 'application/json', ...a.headers } }
			);
		});
	}

	private route(
		method: string,
		path: string,
		body: Uint8Array | null,
		headers: Record<string, string>
	): Answer {
		let m: RegExpMatchArray | null;
		const json = () => JSON.parse(text.decode(body ?? new Uint8Array())) as Record<string, unknown>;
		if (method === 'POST' && path === '/uploads') {
			const id = String(100 + this.next++);
			this.uploads.set(id, { purpose: String(json().purpose), bytes: new Uint8Array(0) });
			return { status: 201, body: { upload_id: id, max_bytes: 1 << 30 } };
		}
		if ((m = path.match(/^\/uploads\/(\d+)$/))) {
			const up = this.uploads.get(m[1]);
			if (!up) return refusal(404, 'not_found');
			if (method === 'HEAD')
				return { status: 204, headers: { 'Upload-Offset': String(up.bytes.length) } };
			if (method === 'PUT') {
				if (Number(headers['upload-offset']) !== up.bytes.length)
					return refusal(409, 'offset_mismatch', { offset: up.bytes.length });
				const joined = new Uint8Array(up.bytes.length + (body?.length ?? 0));
				joined.set(up.bytes);
				joined.set(body ?? new Uint8Array(), up.bytes.length);
				up.bytes = joined;
				return { status: 204, headers: { 'Upload-Offset': String(joined.length) } };
			}
		}
		if (method === 'POST' && (m = path.match(/^\/uploads\/(\d+)\/complete$/))) {
			const up = this.uploads.get(m[1]);
			if (!up) return refusal(404, 'not_found');
			const name = createHash('sha256').update(up.bytes).digest('hex') + '.bin';
			this.blobs.set(name, up.bytes);
			return { status: 201, body: { blob: name, byte_size: up.bytes.length } };
		}
		if (method === 'GET' && (m = path.match(/^\/m\/(.+)$/))) {
			const blob = this.blobs.get(m[1]);
			return blob ? { status: 200, body: blob } : refusal(404, 'not_found');
		}
		if ((m = path.match(/^\/devices\/(\d+)\/link-hello$/))) {
			const target = this.chat.devices.find((d) => d.id === m![1]);
			if (method === 'PUT') {
				const b = json();
				if (!target || target.state !== 'pending') return refusal(404, 'not_found');
				const source = this.chat.devices.find((d) => d.id === b.source_device_id);
				if (!source || source.state !== 'active' || this.chat.sessionDevice !== source.id)
					return refusal(403, 'forbidden');
				if (fromBase64(String(b.nonce_a)).length !== 16) return refusal(422, 'validation_failed');
				if (typeof b.c !== 'string' || fromBase64(b.c).length !== 16)
					return refusal(422, 'validation_failed');
				// A stored reveal holds the row against another device until a new code clears it; the
				// source of the stored hello may replace it.
				const stored = this.hellos.get(m[1]);
				if (stored?.nonceB && stored.source !== source.id) return refusal(409, 'conflict');
				if (this.accountWaitS !== null)
					return {
						...refusal(429, 'rate_limited', { reason: 'link_hellos_account' }),
						headers: { 'Retry-After': String(this.accountWaitS) }
					};
				const count = this.helloCounts.get(m[1]) ?? 0;
				if (count >= 5) return refusal(429, 'rate_limited', { reason: 'link_hellos' });
				this.helloCounts.set(m[1], count + 1);
				this.hellos.set(m[1], {
					source: source.id,
					nonceA: String(b.nonce_a),
					c: b.c,
					nonceB: null
				});
				return { status: 204 };
			}
			if (method === 'DELETE') {
				if (!target) return refusal(404, 'not_found');
				const stored = this.hellos.get(m[1]);
				// B makes a new code: the row goes and nothing is given back. The source chooses
				// another code: the row goes and its hello is given back.
				if (this.chat.sessionDevice === m[1]) {
					this.hellos.delete(m[1]);
					return { status: 204 };
				}
				if (!stored || this.chat.sessionDevice !== stored.source) return refusal(404, 'not_found');
				this.hellos.delete(m[1]);
				this.helloCounts.set(m[1], Math.max((this.helloCounts.get(m[1]) ?? 0) - 1, 0));
				return { status: 204 };
			}
			const held = this.hellos.get(m[1]);
			if (!held || !target || this.chat.sessionDevice !== m[1]) return refusal(404, 'not_found');
			const source = this.chat.devices.find((d) => d.id === held.source)!;
			return {
				status: 200,
				body: {
					source_device_id: held.source,
					source_signature_key: source.signature_key,
					nonce_a: held.nonceA,
					c: held.c
				}
			};
		}
		if ((m = path.match(/^\/devices\/(\d+)\/link-reveal$/))) {
			const held = this.hellos.get(m[1]);
			if (method === 'PUT') {
				if (!held || this.chat.sessionDevice !== m[1]) return refusal(404, 'not_found');
				const b = json();
				const nonce = String(b.nonce_b);
				// The reveal names the hello it answers; one that was replaced meanwhile is refused.
				if (b.nonce_a !== held.nonceA) return refusal(409, 'conflict');
				if (held.nonceB !== null && held.nonceB !== nonce) return refusal(409, 'conflict');
				held.nonceB = nonce;
				return { status: 204 };
			}
			if (!held || this.chat.sessionDevice !== held.source) return refusal(404, 'not_found');
			return { status: 200, body: { nonce_a: held.nonceA, nonce_b: held.nonceB } };
		}
		if ((m = path.match(/^\/devices\/(\d+)\/history$/))) {
			const target = this.chat.devices.find((d) => d.id === m![1]);
			if (method === 'PUT') {
				const b = json();
				if (!target || target.state !== 'active') return refusal(404, 'not_found');
				const source = this.chat.devices.find((d) => d.id === b.source_device_id);
				if (!source || source.state !== 'active') return refusal(403, 'forbidden');
				// Only the session bound to the source device writes the record (Revision 67).
				if (this.chat.sessionDevice !== source.id) return refusal(403, 'forbidden');
				if (!this.blobs.has(String(b.blob))) return refusal(404, 'not_found');
				this.history.set(m[1], { source: source.id, blob: String(b.blob) });
				return { status: 204 };
			}
			if (method === 'GET') {
				const held = this.history.get(m[1]);
				if (!held || !target || target.state !== 'active') return refusal(404, 'not_found');
				// Only the session that registered the device reads its record (Revision 65).
				if (this.chat.sessionDevice !== m[1]) return refusal(404, 'not_found');
				// The record goes with the first fetch (H5); the file stays.
				this.history.delete(m[1]);
				return {
					status: 200,
					body: {
						blob_url: `/m/${held.blob}`,
						byte_size: this.blobs.get(held.blob)!.length,
						source_device_id: held.source
					}
				};
			}
		}
		if (path === '/me/backup') {
			if (method === 'GET') {
				if (!this.backup) return refusal(404, 'not_found');
				return {
					status: 200,
					body: {
						device_id: this.backup.device_id,
						blob_url: `/m/${this.backup.blob}`,
						byte_size: this.blobs.get(this.backup.blob)!.length,
						kdf_salt: this.backup.kdf_salt,
						format_version: this.backup.format_version,
						version: this.backupVersion,
						updated_at: this.backup.updated_at
					}
				};
			}
			if (method === 'DELETE') {
				this.backup = null;
				this.backupVersion = 0;
				return { status: 204 };
			}
			if (method === 'PUT') {
				const b = json();
				const device = this.chat.devices.find((d) => d.id === b.device_id);
				if (!device || device.state !== 'active') return refusal(404, 'not_found');
				if (this.backup && this.backup.device_id !== b.device_id) return refusal(409, 'conflict');
				if (b.format_version !== 1 || fromBase64(String(b.kdf_salt)).length !== 16)
					return refusal(422, 'validation_failed');
				if (!this.blobs.has(String(b.blob))) return refusal(404, 'not_found');
				const expected = b.expected_version;
				if (typeof expected !== 'number' || !Number.isInteger(expected) || expected < 0)
					return refusal(422, 'validation_failed');
				const same = this.backup?.blob === b.blob && this.backup?.kdf_salt === b.kdf_salt;
				if (same) return { status: 200, body: { version: this.backupVersion } };
				if (expected !== this.backupVersion) {
					if (this.releaseRefused) this.blobs.delete(String(b.blob));
					return refusal(409, 'conflict', { reason: 'version', version: this.backupVersion });
				}
				if (this.refuseOldIdentity)
					return refusal(409, 'conflict', { reason: 'old_identity', identity_seq: 2 });
				this.backupVersion += 1;
				this.backup = {
					device_id: String(b.device_id),
					blob: String(b.blob),
					kdf_salt: String(b.kdf_salt),
					format_version: 1,
					updated_at: new Date().toISOString()
				};
				return { status: 200, body: { version: this.backupVersion } };
			}
		}
		return refusal(404, 'not_found');
	}

	// Every request that left, as one text (bodies as text, blobs as latin1), for a leak search.
	everything(): string {
		return this.seen
			.map((r) =>
				[
					r.method,
					r.url,
					JSON.stringify(r.headers),
					r.text,
					r.bytes ? Buffer.from(r.bytes).toString('latin1') : ''
				].join('\n')
			)
			.join('\n');
	}
}

// The recovery key the tests use, and what the fake escrow of chat-fakes seals the seed under.
export const KEY_TEXT = '0' + 'ABCDEFGHJKMNPQRSTVWXYZ0123456789'.repeat(2).slice(0, 51);

// Two browsers of one user on one faked server: A, with a certified device, a chat and a contact,
// and B, a fresh browser with its own storage. `onB` runs work as B, with B's storage and B's
// session, and puts A back after.
export async function linkWorld() {
	const w: World = await chatWorld();
	const mod = Object.assign(w.mod, archiveFunctions()) as ArchiveModule;
	const { sealEscrow } = await import('./chat-fakes.ts');
	const escrowKey = w.mod.recovery_key_parse(KEY_TEXT);
	w.server.base.escrow = {
		status: 200,
		body: {
			user_id: ALICE,
			identity_key: w.server.key,
			seq: w.server.seq,
			escrow: b64(sealEscrow(w.seed, escrowKey)),
			escrow_salt: b64(new Uint8Array(16))
		}
	};
	const link = new LinkServer(w.server);
	link.install();
	const idbA = w.idb;
	const idbB = new FakeIndexedDB();
	let bSession: string | null = null;
	async function onB<T>(work: () => Promise<T>): Promise<T> {
		const aSession = w.server.sessionDevice;
		vi.stubGlobal('indexedDB', idbB);
		w.server.sessionDevice = bSession;
		try {
			return await work();
		} finally {
			bSession = w.server.sessionDevice;
			w.server.sessionDevice = aSession;
			vi.stubGlobal('indexedDB', idbA);
		}
	}
	return {
		...w,
		mod,
		link,
		idbA,
		idbB,
		onB,
		escrowKey,
		recoveryKeyText: KEY_TEXT,
		origin: 'https://app.test'
	};
}

export type LinkWorld = Awaited<ReturnType<typeof linkWorld>>;

// A second browser that has the recovery key and nothing else: it unlocks the seed, registers and
// certifies itself, as a browser with no other device does. `with` runs work as that browser with
// its chat open, and closes the chat after.
export async function recoveredBrowser(w: LinkWorld, name = 'Phone B') {
	const io = { userId: ALICE, module: w.module, name };
	const { store, deviceId } = await w.onB(async () => {
		const store = await openStore(ALICE);
		await unlockFromEscrow(w.recoveryKeyText, { ...io, store });
		const { device } = await ensureDevice(store, io);
		return { store, deviceId: device.deviceId };
	});
	return {
		store,
		deviceId,
		io,
		async with<T>(work: (chat: Chat, store: ChatStore) => Promise<T>): Promise<T> {
			return w.onB(async () => {
				const chat = await Chat.open({
					userId: ALICE,
					store,
					module: w.module,
					sleep: async () => {}
				});
				try {
					return await work(chat, store);
				} finally {
					await chat.close();
				}
			});
		}
	};
}

// Every byte a browser keeps on disk, as one buffer to search: what a script that read the raw
// IndexedDB would see.
export function rawBytes(idb: FakeIndexedDB): Buffer {
	const parts: Buffer[] = [];
	const walk = (value: unknown): void => {
		if (value instanceof ArrayBuffer) parts.push(Buffer.from(value));
		else if (ArrayBuffer.isView(value))
			parts.push(Buffer.from(value.buffer, value.byteOffset, value.byteLength));
		else if (typeof value === 'string') parts.push(Buffer.from(value));
		else if (value && typeof value === 'object' && !(value instanceof CryptoKey))
			for (const v of Object.values(value)) walk(v);
	};
	for (const [key, value] of idb.records()) {
		walk(String(key));
		walk(value);
	}
	return Buffer.concat(parts);
}
