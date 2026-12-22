// Key package upkeep (DESIGN 4.10.5, DECISIONS Revision 47): this device keeps 100 one-time key
// packages and one last-resort package on the server. It refills one-time packages when the stock
// falls below 20, using the count the server reports on the connection the device makes anyway
// (`reported`), so the `device` rate rule is spent only when no such count is at hand; and it
// replaces the last-resort package long before its lifetime (84 days) ends.
//
// A package is useless without the private half the MLS state holds, so the state is saved before
// anything is uploaded, and a save names the version it read (store.putIf). Two tabs that refill
// at once, in a browser with or without Web Locks, therefore never write over each other's
// private halves: the loser generates again on top of the winner's state.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { ChatModule } from './mls.ts';
import { Applied, packState, unpackState } from './applied.ts';
import { chatModule, fromBase64 } from './mls.ts';
import { DeviceError, MLS_STATE, deviceFailure, readDevice, type DeviceIO } from './device.ts';
import { ChatStoreError, type ChatStore } from './store.ts';

export { MLS_STATE };

export const KEY_PACKAGE_STOCK = 100;
export const KEY_PACKAGE_LOW = 20;
// The last-resort package is replaced after 56 days, four weeks before the 84 days OpenMLS gives
// it, so a device that is opened only now and then still holds a valid one.
export const LAST_RESORT_RENEW_MS = 56 * 86_400_000;
export const KEY_PACKAGE_META = 'keypackages';

const text = new TextDecoder();
const encode = new TextEncoder();

// `locked` says the caller already holds the state lock of this user (withStateLock), so the
// update does not ask for it again: the lock is not reentrant.
// `signal` ends the wait for the lock, as a chat that closes does not wait for another tab's.
export type KeyPackageIO = DeviceIO & { deviceId: string; locked?: boolean; signal?: AbortSignal };

// One Web Lock for each user's MLS state, held by whatever reads, changes and saves it, so two tabs
// of one device cannot interleave. Where the browser has no Web Locks nothing is held and the
// tabs rely on the versioned writes of the store alone (DESIGN 4.10.7).
export function withStateLock<T>(
	userId: string,
	run: () => Promise<T>,
	signal?: AbortSignal
): Promise<T> {
	const locks = typeof navigator === 'undefined' ? undefined : navigator.locks;
	if (!locks) return run();
	return locks.request(`chat-state:${userId}`, signal ? { signal } : {}, () => run());
}

export type UpkeepResult = {
	uploaded: number;
	lastResort: boolean;
	// The server held as many packages as it allows, because another refill came first.
	capped: boolean;
};

// Loads the MLS state of this device (or makes it from the key pair), lets `change` use it, and
// saves it only while it is still the version read; false from `change` makes no save. Returns
// what `change` returned, or null when another tab saved first, so the caller reads again. Every
// change of the MLS state, by any track, goes through here. `settle` runs on what `change` returned
// before the state is saved: the module deletes a message's key as it reads it, so a message whose
// key is gone from the saved state must already be written where the next page will find it.
export async function updateClient<T>(
	store: ChatStore,
	io: KeyPackageIO,
	change: (client: ReturnType<ChatModule['MlsClient']['create']>, applied: Applied) => T,
	settle?: (out: T) => Promise<void>
): Promise<T | null> {
	return io.locked
		? update(store, io, change, settle)
		: withStateLock(io.userId, () => update(store, io, change, settle), io.signal);
}

async function update<T>(
	store: ChatStore,
	io: KeyPackageIO,
	change: (client: ReturnType<ChatModule['MlsClient']['create']>, applied: Applied) => T,
	settle?: (out: T) => Promise<void>
): Promise<T | null> {
	const rec = await readDevice(store);
	if (!rec || rec.deviceId !== io.deviceId) throw new DeviceError('no_device');
	let mod: ChatModule;
	try {
		mod = await (io.module ?? chatModule)();
	} catch {
		throw new DeviceError('module');
	}
	const held = await store.read(MLS_STATE);
	const kept = held ? unpackState(held.bytes) : null;
	const applied = kept?.applied ?? new Applied();
	const keypair = fromBase64(rec.keypair);
	const client = kept
		? mod.MlsClient.load(kept.state)
		: mod.MlsClient.create(keypair, io.userId, io.deviceId);
	keypair.fill(0);
	try {
		const out = change(client, applied);
		applied.keepOnly((group) => {
			try {
				client.epoch(group);
				return true;
			} catch {
				return false;
			}
		});
		// The state is serialised before the settle step runs, so between that step and the save
		// nothing is left to do but the write itself. The list of applied commits goes in the same
		// value, so one write holds both.
		const bytes = packState(client.save(), applied);
		if (settle) await settle(out);
		const saved = await store.putIf(MLS_STATE, bytes, held?.version ?? null);
		return saved ? out : null;
	} finally {
		client.free?.();
	}
}

async function meta(store: ChatStore): Promise<{ lastResortAt: number | null }> {
	const bytes = await store.get(KEY_PACKAGE_META);
	return bytes ? JSON.parse(text.decode(bytes)) : { lastResortAt: null };
}

async function count(deviceId: string): Promise<{ one_time: number; has_last_resort: boolean }> {
	try {
		return await api('GET', `/devices/${deviceId}/key-packages/count`);
	} catch (e) {
		throw deviceFailure(e);
	}
}

// The module answers the last-resort package as a JSON string, a quoted base64 value; the server
// takes the bare base64. Anything else than a string is a failure of the module.
function lastResortOf(answer: string): string {
	let parsed: unknown;
	try {
		parsed = JSON.parse(answer);
	} catch {
		throw new DeviceError('module');
	}
	if (typeof parsed !== 'string') throw new DeviceError('module');
	return parsed;
}

const ATTEMPTS = 5;

// One round of upkeep: a refill below the low mark, the last-resort package when it is missing or
// old. `reported`: the one-time count the server told this device on connecting.
export async function upkeepKeyPackages(
	store: ChatStore,
	io: KeyPackageIO,
	options: { reported?: number } = {}
): Promise<UpkeepResult> {
	const now = (io.now ?? Date.now)();
	const rec = await readDevice(store);
	if (!rec || rec.deviceId !== io.deviceId) throw new DeviceError('no_device');
	for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
		const counted =
			attempt === 0 && options.reported !== undefined
				? { one_time: options.reported, has_last_resort: null }
				: await count(io.deviceId);
		const { lastResortAt } = await meta(store);
		const lastResort =
			counted.has_last_resort === false ||
			lastResortAt === null ||
			now - lastResortAt >= LAST_RESORT_RENEW_MS;
		let need = counted.one_time < KEY_PACKAGE_LOW ? KEY_PACKAGE_STOCK - counted.one_time : 0;
		// An upload with no one-time package is refused, so a last-resort package goes with one.
		if (lastResort) need = Math.max(need, 1);
		if (need === 0) return { uploaded: 0, lastResort: false, capped: false };
		need = Math.min(need, KEY_PACKAGE_STOCK);
		let made: { packages: string[]; last: string | null } | null;
		try {
			made = await updateClient(store, io, (client) => ({
				packages: JSON.parse(client.new_key_packages(need)) as string[],
				last: lastResort ? lastResortOf(client.new_last_resort_key_package()) : null
			}));
		} catch (e) {
			if (e instanceof DeviceError || e instanceof ChatStoreError) throw e;
			throw new DeviceError('module');
		}
		// Another tab saved first: nothing was uploaded, so count and make them again.
		if (!made) continue;
		try {
			await api<void>('POST', `/devices/${io.deviceId}/key-packages`, {
				key_packages: made.packages,
				last_resort: made.last
			});
		} catch (e) {
			if (e instanceof ApiFailure && e.status === 409 && e.extra?.limit === 'key_packages')
				return { uploaded: 0, lastResort: false, capped: true };
			throw deviceFailure(e);
		}
		if (made.last)
			await store.put(KEY_PACKAGE_META, encode.encode(JSON.stringify({ lastResortAt: now })));
		return { uploaded: made.packages.length, lastResort: made.last !== null, capped: false };
	}
	throw new DeviceError('store');
}
