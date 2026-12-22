// This browser as a chat device (DESIGN 4.10.2, DECISIONS Revisions 43 and 46): its signature key
// pair kept in the chat store, its registration with the server, its certificate signed with the
// identity seed this browser holds and renewed before it runs out, the unlocking of the seed from
// the escrow on a new browser, and the rotation of the identity when the directory says it is due.
//
// Every write here assumes a second tab doing the same thing at once, and that the browser may
// have no Web Locks. The registration keeps its key pair in the store before it asks the server
// (a write that names "no record yet", so one tab's pair wins), and a retry or a second tab sends
// the same key: the server answers 409 with the device already bound to the session, and the
// device is adopted only when its key is ours. A certificate renewal that finds another tab
// renewed first counts as done. The seed is written only after a second read of the escrow still
// shows the key it opened to.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { Directory, OwnDevice } from '#lib/api/types.ts';
import { retryWait } from '#lib/auth/errors.ts';
import { IdentityChangeError, type ChangeKit, CERTIFICATE_MS } from '#lib/identity/change.ts';
import { rotateIdentity } from '#lib/identity/rotate.ts';
import { IdentityStoreError, identitySeed, saveIdentitySeed } from '#lib/identity/store.ts';
import { chatModule, fromBase64, toBase64, type ChatModule } from './mls.ts';
import { followOwnRotation, ownKeyDirectory, pinOwn } from './pins.ts';
import { openStore, type ChatStore } from './store.ts';

export const DEVICE = 'device';
export const MLS_STATE = 'mls';
// A device renews when its certificate has less than this left.
export const RENEW_WITHIN_MS = 7 * 86_400_000;
const DAY_MS = 86_400_000;

export type DeviceErrorKind =
	| 'unreachable'
	| 'signed_out'
	| 'rate'
	| 'no_seed'
	| 'stale'
	| 'rotation_due'
	| 'no_device'
	| 'not_active'
	| 'bound_elsewhere'
	| 'limit'
	| 'bad_key'
	| 'wrong_key'
	| 'other_user'
	| 'changed'
	| 'conflict'
	| 'busy'
	| 'replayed'
	| 'no_identity'
	| 'refused'
	| 'clock'
	| 'module'
	| 'store'
	| 'step_up'
	| 'wrong_password';

// The sentence for each failure; the server's own message is never shown.
export const DEVICE_SENTENCES: Record<DeviceErrorKind, string> = {
	unreachable: 'The server could not be reached. Check your connection and try again.',
	signed_out: 'You are signed out. Sign in again.',
	rate: 'Too many attempts. Try again later.',
	no_seed:
		'This browser does not hold your chat key yet. Enter your recovery key to unlock it here.',
	stale:
		'The chat key in this browser is out of date, so it cannot vouch for a device. Open the app on a device that is up to date, or unlock this browser again with your recovery key.',
	rotation_due:
		'A device was removed, so your chat key must change before a new device can join. Open the app on one of your other devices to change it.',
	no_device: 'This browser is not registered as a device yet.',
	not_active: 'This browser is not one of your active devices.',
	bound_elsewhere:
		'This sign in is already tied to a different device. Sign out and sign in again to register this browser.',
	limit: 'You have 8 devices already. Remove one you no longer use, then try again.',
	bad_key: 'That does not look like a recovery key. Check it against your recovery kit.',
	wrong_key: 'That recovery key does not open your chat key. Check it against your recovery kit.',
	other_user:
		'This browser is now signed in to another account, so nothing was changed. Sign in to the account you started with to finish.',
	changed:
		'Your chat key changed while this was running, so nothing was saved. Try again with your latest recovery key.',
	// Only the unlock raises this: the seed store already holds another seed.
	conflict: 'A different chat key is already stored in this browser for your account.',
	// A 409 the contract does not define for the route it came from.
	busy: 'Something changed on the server while this ran. Reload the page and try again.',
	// The certificate PUT answered 409 because it was not issued later than the one stored.
	replayed:
		'This device was confirmed a moment ago, from another window. Reload the page to see it.',
	no_identity: 'Your account has no chat key yet, so there is nothing to unlock.',
	refused: 'The server did not accept this. Reload the page and try again.',
	clock:
		'The server did not accept the new certificate. The clock on this device may be wrong. Check it, then try again.',
	module: 'The encryption module could not be loaded. Check your connection and try again.',
	store: 'This browser could not keep the chat data it needs.',
	step_up: 'Your confirmation has run out. Confirm again to go on.',
	wrong_password: 'Wrong password.'
};

export class DeviceError extends Error {
	kind: DeviceErrorKind;
	constructor(kind: DeviceErrorKind, sentence: string = DEVICE_SENTENCES[kind]) {
		super(sentence);
		this.name = 'DeviceError';
		this.kind = kind;
	}
}

// What a failed request means, for every request this file and keypackages.ts make.
export function deviceFailure(
	failure: unknown,
	route: 'register' | 'certificate' | null = null
): DeviceError {
	if (failure instanceof DeviceError) return failure;
	if (failure instanceof IdentityStoreError) return new DeviceError('store');
	if (
		!(failure instanceof ApiFailure) ||
		failure.status === 0 ||
		failure.status < 300 ||
		failure.status >= 500
	)
		return new DeviceError('unreachable');
	const wait = retryWait(failure);
	if (wait) return new DeviceError('rate', wait.words);
	switch (failure.status) {
		case 401:
			return new DeviceError(
				failure.code === 'invalid_credentials' ? 'wrong_password' : 'signed_out'
			);
		case 403:
			return new DeviceError(failure.code === 'step_up_required' ? 'step_up' : 'refused');
		case 404:
			return new DeviceError('not_active');
		case 409:
			// Each route defines its own 409 bodies (DESIGN 4.2.12); any other body, from a route
			// that does not define it, gets the neutral sentence.
			if (route === 'register' && failure.extra?.limit === 'devices')
				return new DeviceError('limit');
			if (route === 'certificate') {
				if (failure.extra?.rotation_due) return new DeviceError('rotation_due');
				if (failure.extra && 'identity_seq' in failure.extra) return new DeviceError('changed');
				// A bare 409 is a renewal not issued later than the one stored.
				if (!failure.extra) return new DeviceError('replayed');
			}
			return new DeviceError('busy');
		case 422:
			return new DeviceError('refused');
	}
	return new DeviceError('refused');
}

export type DeviceIO = {
	userId: string;
	module?: () => Promise<ChatModule>;
	// The name the device registers under; the browser and system by default.
	name?: string;
	now?: () => number;
	// The chat store of this browser, when the caller has it open; the unlock pins the user's own
	// key in it and opens one when there is none.
	store?: ChatStore;
};

async function loadModule(io: DeviceIO): Promise<ChatModule> {
	try {
		return await (io.module ?? chatModule)();
	} catch {
		throw new DeviceError('module');
	}
}

// What this browser keeps of its device. `keypair` is the signature key pair, which only this
// browser holds; `deviceId` is null until the server has answered the registration.
export type StoredDevice = {
	keypair: string;
	publicKey: string;
	name: string;
	deviceId: string | null;
};
export type Registered = StoredDevice & { deviceId: string };

const text = new TextDecoder();
const encode = new TextEncoder();

export async function readDevice(store: ChatStore): Promise<StoredDevice | null> {
	const bytes = await store.get(DEVICE);
	return bytes ? (JSON.parse(text.decode(bytes)) as StoredDevice) : null;
}

// "Firefox on Windows", from the user agent; what the device list shows to tell devices apart.
export function defaultDeviceName(
	userAgent: string = globalThis.navigator?.userAgent ?? ''
): string {
	const browser = /Edg\//.test(userAgent)
		? 'Edge'
		: /OPR\//.test(userAgent)
			? 'Opera'
			: /Firefox\//.test(userAgent)
				? 'Firefox'
				: /Chrome\/|CriOS\//.test(userAgent)
					? 'Chrome'
					: /Safari\//.test(userAgent)
						? 'Safari'
						: 'This browser';
	const system = /Android/.test(userAgent)
		? 'Android'
		: /iPhone|iPad/.test(userAgent)
			? 'iOS'
			: /Windows/.test(userAgent)
				? 'Windows'
				: /Mac OS X|Macintosh/.test(userAgent)
					? 'macOS'
					: /Linux|X11/.test(userAgent)
						? 'Linux'
						: '';
	return system ? `${browser} on ${system}` : browser;
}

const ATTEMPTS = 6;

// Records the server's device id with the key pair, whatever another tab wrote meanwhile.
export async function keepDeviceId(store: ChatStore, deviceId: string): Promise<Registered> {
	for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
		const held = await store.read(DEVICE);
		if (!held) throw new DeviceError('store');
		const rec = JSON.parse(text.decode(held.bytes)) as StoredDevice;
		if (rec.deviceId === deviceId) return rec as Registered;
		if (rec.deviceId) throw new DeviceError('bound_elsewhere');
		rec.deviceId = deviceId;
		if (await store.putIf(DEVICE, encode.encode(JSON.stringify(rec)), held.version))
			return rec as Registered;
	}
	throw new DeviceError('store');
}

// The device the session is bound to, adopted only when its key is the one this browser holds.
async function adopt(store: ChatStore, rec: StoredDevice, deviceId: string): Promise<Registered> {
	let devices: OwnDevice[];
	try {
		devices = await api<OwnDevice[]>('GET', '/me/devices');
	} catch (e) {
		throw deviceFailure(e);
	}
	const row = devices.find((d) => d.id === deviceId);
	if (!row || row.signature_key !== rec.publicKey || row.state === 'revoked')
		throw new DeviceError('bound_elsewhere');
	return keepDeviceId(store, deviceId);
}

// Registers this browser: its key pair kept first, then POST /devices. Safe to repeat and to run
// in two tabs: they end with one device row, and both hold its id.
export async function registerDevice(store: ChatStore, io: DeviceIO): Promise<Registered> {
	let held = await store.read(DEVICE);
	if (!held) {
		const mod = await loadModule(io);
		let keypair: Uint8Array;
		let publicKey: Uint8Array;
		try {
			keypair = mod.generate_signature_keypair();
			publicKey = mod.signature_public_key(keypair);
		} catch {
			throw new DeviceError('module');
		}
		const rec: StoredDevice = {
			keypair: toBase64(keypair),
			publicKey: toBase64(publicKey),
			name: io.name ?? defaultDeviceName(),
			deviceId: null
		};
		keypair.fill(0);
		// Another tab's pair, written first, is the one both use: the read after the write finds
		// whichever pair won.
		await store.putIf(DEVICE, encode.encode(JSON.stringify(rec)), null);
		held = await store.read(DEVICE);
	}
	if (!held) throw new DeviceError('store');
	const rec = JSON.parse(text.decode(held.bytes)) as StoredDevice;
	if (rec.deviceId) return rec as Registered;
	try {
		const row = await api<OwnDevice>('POST', '/devices', {
			name: rec.name,
			signature_key: rec.publicKey
		});
		return await keepDeviceId(store, row.id);
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 409 && typeof e.extra?.device_id === 'string')
			return adopt(store, rec, e.extra.device_id);
		// A bare 409 is not defined for this route. The loser of a race with another tab may find the
		// device its own key made already, and then it is that device, silently.
		if (e instanceof ApiFailure && e.status === 409 && !e.extra) {
			const mine = (await listDevices()).find(
				(d) => d.signature_key === rec.publicKey && d.state !== 'revoked'
			);
			if (mine) return keepDeviceId(store, mine.id);
		}
		throw deviceFailure(e, 'register');
	}
}

// The identity this browser must vouch for: the server's own read, naming its user.
export type Held = { key: string; seq: number; escrow: string; salt: string };

export async function readEscrow(userId: string): Promise<Held> {
	let held: {
		user_id?: string;
		identity_key: string;
		seq: number;
		escrow: string;
		escrow_salt: string;
	};
	try {
		held = await api<typeof held>('GET', '/me/identity/escrow');
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 404) throw new DeviceError('no_identity');
		throw deviceFailure(e);
	}
	if (held.user_id !== userId) throw new DeviceError('other_user');
	return { key: held.identity_key, seq: held.seq, escrow: held.escrow, salt: held.escrow_salt };
}

// Runs `work` with this browser's seed and the identity the server holds, after checking that the
// seed is that identity's seed: a certificate made from any other seed would be refused, and a
// seed from an older identity must not be used for anything. The seed is zeroed after.
export async function withSeed<T>(
	io: DeviceIO,
	mod: ChatModule,
	work: (seed: Uint8Array, held: Held) => Promise<T>
): Promise<T> {
	let seed: Uint8Array | null;
	try {
		seed = await identitySeed(io.userId);
	} catch (e) {
		throw deviceFailure(e);
	}
	if (!seed) throw new DeviceError('no_seed');
	try {
		const held = await readEscrow(io.userId);
		if (!matches(mod, seed, io.userId, held.key)) throw new DeviceError('stale');
		return await work(seed, held);
	} finally {
		seed.fill(0);
	}
}

// Whether `seed` is the seed of `identityKey`: it signs a throwaway certificate that verifies
// under that key. No function of sn-mls turns a seed into its public key, and this uses none.
export function matches(
	mod: ChatModule,
	seed: Uint8Array,
	userId: string,
	identityKey: string
): boolean {
	try {
		const now = BigInt(Date.now());
		const probeKey = new Uint8Array(32).fill(7);
		const cert = mod.sign_device_certificate(seed, userId, '1', probeKey, now, now + 1000n);
		return mod.verify_device_certificate(
			fromBase64(identityKey),
			userId,
			'1',
			probeKey,
			now,
			now + 1000n,
			cert,
			now
		);
	} catch {
		return false;
	}
}

// One certificate for one device, valid from now for the longest span the server accepts. From
// the device's own session no step up is sent; for another device `password` is the step up.
export async function putCertificate(
	io: DeviceIO,
	mod: ChatModule,
	seed: Uint8Array,
	held: Held,
	device: { id: string; signature_key: string },
	password: string | null
): Promise<OwnDevice> {
	const issued = (io.now ?? Date.now)();
	const expires = issued + CERTIFICATE_MS;
	let certificate: Uint8Array;
	try {
		certificate = mod.sign_device_certificate(
			seed,
			io.userId,
			device.id,
			fromBase64(device.signature_key),
			BigInt(issued),
			BigInt(expires)
		);
	} catch {
		throw new DeviceError('module');
	}
	const body: Record<string, unknown> = {
		identity_seq: held.seq,
		issued_at_ms: issued,
		expires_at_ms: expires,
		certificate: toBase64(certificate)
	};
	if (password !== null) body.password = password;
	try {
		return await api<OwnDevice>('PUT', `/devices/${device.id}/certificate`, body);
	} catch (e) {
		if (e instanceof ApiFailure && e.status === 422) throw new DeviceError('clock');
		throw deviceFailure(e, 'certificate');
	}
}

// This browser's device certifies itself with the seed this browser holds, from the session
// bound to it: no step up (DECISIONS Revision 43). A rotation that is due refuses it (409), and
// the sentence says another device must change the key first.
export async function certifyDevice(store: ChatStore, io: DeviceIO): Promise<OwnDevice> {
	const rec = await readDevice(store);
	if (!rec?.deviceId) throw new DeviceError('no_device');
	const mod = await loadModule(io);
	return withSeed(io, mod, async (seed, held) => {
		const row = await putCertificate(
			io,
			mod,
			seed,
			held,
			{ id: rec.deviceId!, signature_key: rec.publicKey },
			null
		);
		// The seed was just checked against this key, so it is the user's own: pin it.
		await pinOwn(store, ownKeyDirectory(io.userId, held.key, held.seq));
		return row;
	});
}

export async function listDevices(): Promise<OwnDevice[]> {
	try {
		return await api<OwnDevice[]>('GET', '/me/devices');
	} catch (e) {
		throw deviceFailure(e);
	}
}

// Registers this browser when it has no device the server knows, and certifies it when it is not
// active. A device the server shows as revoked is gone: it registers anew with a fresh key pair
// (a revoked key is never certified again), and the state kept for the old device is removed.
export async function ensureDevice(
	store: ChatStore,
	io: DeviceIO
): Promise<{ device: Registered; state: 'active' | 'pending' }> {
	const rec = await readDevice(store);
	if (rec?.deviceId) {
		const row = (await listDevices()).find((d) => d.id === rec.deviceId);
		if (!row || row.state === 'revoked') {
			await store.remove(DEVICE);
			await store.remove(MLS_STATE);
		}
	}
	const device = await registerDevice(store, io);
	const row = (await listDevices()).find((d) => d.id === device.deviceId);
	if (row?.state === 'active') return { device, state: 'active' };
	try {
		await certifyDevice(store, io);
	} catch (e) {
		// Another tab certified this device between the list and the certificate.
		if (!(e instanceof DeviceError) || e.kind !== 'replayed') throw e;
		const now = (await listDevices()).find((d) => d.id === device.deviceId);
		if (now?.state !== 'active') throw e;
	}
	return { device, state: 'active' };
}

export type RenewResult = {
	renewed: string[];
	skipped: string[];
	rotationDue: boolean;
	error?: DeviceError;
};

export type RenewIO = DeviceIO & {
	// Another device's certificate needs a step up; asked once, and a null leaves them alone.
	stepUp?: () => Promise<string | null>;
};

// Renews when any active device has less than 7 days left: this browser's own certificate from its
// own session, and every other active device only with a step up (DECISIONS Revision 43). A
// renewal another tab made first counts as made.
export async function renewCertificates(store: ChatStore, io: RenewIO): Promise<RenewResult> {
	const result: RenewResult = { renewed: [], skipped: [], rotationDue: false };
	const rec = await readDevice(store);
	if (!rec?.deviceId) return result;
	const now = (io.now ?? Date.now)();
	const devices = await listDevices();
	const active = devices.filter((d) => d.state === 'active');
	if (!active.some((d) => (d.expires_at_ms ?? 0) - now < RENEW_WITHIN_MS)) return result;
	const mod = await loadModule(io);
	const own = active.find((d) => d.id === rec.deviceId);
	const others = active.filter((d) => d.id !== rec.deviceId);
	let password: string | null | undefined;
	try {
		await withSeed(io, mod, async (seed, held) => {
			const issue = async (device: OwnDevice, pw: string | null): Promise<void> => {
				try {
					await putCertificate(io, mod, seed, held, device, pw);
					result.renewed.push(device.id);
				} catch (e) {
					if (!(e instanceof DeviceError)) throw e;
					if (e.kind === 'rotation_due') {
						result.rotationDue = true;
						return;
					}
					if (e.kind !== 'replayed') throw e;
					// The renewal was not issued later than the stored one: another tab renewed first.
					const fresh = (await listDevices()).find((d) => d.id === device.id);
					if (fresh && (fresh.expires_at_ms ?? 0) - (io.now ?? Date.now)() >= RENEW_WITHIN_MS)
						result.renewed.push(device.id);
					else throw e;
				}
			};
			if (own) await issue(own, null);
			for (const device of others) {
				if (result.rotationDue) break;
				if (password === undefined) password = io.stepUp ? await io.stepUp() : null;
				if (password === null) result.skipped.push(device.id);
				else await issue(device, password);
			}
		});
	} catch (e) {
		result.error = e instanceof DeviceError ? e : deviceFailure(e);
		if (result.renewed.length === 0 && result.skipped.length === 0) throw result.error;
	}
	return result;
}

// Runs `run` now and then once a day while the page is open. A failed run is tried again the
// next day. The returned function stops it and answers once the run that was under way has ended,
// so nothing of it is still running when the caller signs the user out.
export function startCertificateUpkeep(
	run: () => Promise<unknown>,
	intervalMs: number = DAY_MS
): () => Promise<void> {
	let running: Promise<unknown> = Promise.resolve();
	let stopped = false;
	const tick = () => {
		if (stopped) return;
		running = run().catch(() => {});
	};
	tick();
	const timer = setInterval(tick, intervalMs);
	return async () => {
		stopped = true;
		clearInterval(timer);
		await running;
	};
}

export async function ownDirectory(userId: string): Promise<Directory | null> {
	try {
		return await api<Directory>('GET', `/users/${userId}/devices`);
	} catch (e) {
		// No active device of the user, this browser's included.
		if (e instanceof ApiFailure && e.status === 404) return null;
		throw deviceFailure(e);
	}
}

export type DueIO = DeviceIO & {
	// The step up the rotation needs: the password, or null for a passkey step up this session
	// just made; null itself when the user gives none.
	stepUp: () => Promise<{ password: string | null } | null>;
	showKit: (kit: ChangeKit) => Promise<boolean>;
};

export type DueResult =
	| 'none'
	| 'rotated'
	| 'declined'
	| 'not_active'
	| 'elsewhere'
	// The directory served an own key this browser has no reason to trust; the page says so.
	| 'foreign_key';

export type OwnPinState = 'ok' | 'unproven' | 'foreign' | 'unwritten';

// The own pin at start (rules of Revision 55): a pin held follows a rotation the pinned
// key signed and nothing else; with no pin held, the served key is pinned only when the seed this
// browser holds is the seed of that key. 'unproven': no pin and no seed, so nothing is known.
// 'unwritten': the pin could not be kept; the next start tries again.
export async function refreshOwnPin(
	store: ChatStore,
	directory: Directory,
	io: DeviceIO
): Promise<OwnPinState> {
	try {
		const mod = await loadModule(io);
		const followed = await followOwnRotation(store, directory, () => Promise.resolve(mod));
		if (followed === 'foreign') return 'foreign';
		if (followed !== 'absent') return 'ok';
		const seed = await identitySeed(io.userId).catch(() => null);
		if (!seed) return 'unproven';
		try {
			if (!matches(mod, seed, io.userId, directory.identity_key)) return 'foreign';
		} finally {
			seed.fill(0);
		}
		return (await pinOwn(store, directory)) ? 'ok' : 'unwritten';
	} catch {
		return 'unwritten';
	}
}

// At start: when the directory shows `rotation_due` and this browser is an active device, rotate
// the identity with the step up the user gives and show the new recovery kit (rotateIdentity). Another tab or device that rotated first ends this as 'elsewhere'.
export async function rotateWhenDue(store: ChatStore, io: DueIO): Promise<DueResult> {
	const rec = await readDevice(store);
	if (!rec?.deviceId) return 'not_active';
	const directory = await ownDirectory(io.userId);
	if (!directory) return 'not_active';
	// The own pin: kept, moved by a rotation the pinned key signed, or set from the seed this browser
	// holds. A key the server serves that none of these vouches for is never pinned, and nothing
	// more is done under it.
	if ((await refreshOwnPin(store, directory, io)) === 'foreign') return 'foreign_key';
	if (!directory.rotation_due) return 'none';
	if (!directory.devices.some((d) => d.id === rec.deviceId)) return 'not_active';
	const step = await io.stepUp();
	if (step === null) return 'declined';
	try {
		await rotateIdentity(rec.deviceId, {
			userId: io.userId,
			password: step.password,
			showKit: io.showKit,
			module: io.module as never
		});
		const fresh = await ownDirectory(io.userId).catch(() => null);
		if (fresh) await pinOwn(store, fresh);
		return 'rotated';
	} catch (e) {
		if (!(e instanceof IdentityChangeError)) throw e;
		const now = await ownDirectory(io.userId).catch(() => null);
		if (now && !now.rotation_due) return 'elsewhere';
		throw e;
	}
}

// Removes a device. This browser's own device with the cookie alone, any other with a step up
// (DESIGN 4.2.12). The server sets `rotation_due`, so the user's next active device rotates.
export async function revokeDevice(
	id: string,
	options: { own: boolean; password: string | null }
): Promise<void> {
	try {
		await api<void>(
			'DELETE',
			`/me/devices/${id}`,
			options.own ? undefined : { password: options.password }
		);
	} catch (e) {
		throw deviceFailure(e);
	}
}

// Opens the seed from the escrow with the recovery key the user typed, on a browser with none.
// The seed is stored only when: the escrow names this user; the seed opened is the seed of the
// key the server holds (an old escrow served again opens an old seed); and a second read of the
// escrow, made just before the write, still shows that key at that seq (a tab that stalled while
// the identity changed writes nothing). Another seed already stored for this user is never
// replaced (store.ts); the same seed twice, as two tabs do, is fine.
export async function unlockFromEscrow(recoveryKeyText: string, io: DeviceIO): Promise<void> {
	const mod = await loadModule(io);
	let key: Uint8Array;
	try {
		key = mod.recovery_key_parse(recoveryKeyText);
	} catch {
		throw new DeviceError('bad_key');
	}
	let seed: Uint8Array | null = null;
	try {
		const first = await readEscrow(io.userId);
		try {
			seed = mod.open_identity_escrow(fromBase64(first.escrow), key, fromBase64(first.salt));
		} catch {
			throw new DeviceError('wrong_key');
		}
		if (!matches(mod, seed, io.userId, first.key)) throw new DeviceError('stale');
		const second = await readEscrow(io.userId);
		if (second.key !== first.key || second.seq !== first.seq) throw new DeviceError('changed');
		try {
			await saveIdentitySeed(io.userId, seed);
		} catch (e) {
			if (e instanceof IdentityStoreError && e.kind === 'conflict')
				throw new DeviceError('conflict');
			throw new DeviceError('store');
		}
		// The seed is stored and was checked against the served key: pin that key as the user's own.
		const store = io.store ?? (await openStore(io.userId).catch(() => null));
		if (store) await pinOwn(store, ownKeyDirectory(io.userId, second.key, second.seq));
	} finally {
		key.fill(0);
		seed?.fill(0);
	}
}
