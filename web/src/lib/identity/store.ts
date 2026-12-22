// The identity seeds kept in this browser, one record per user id, in IndexedDB (DESIGN 4.10.2).
// Each seed is stored only encrypted with AES-GCM under its own key, created by WebCrypto as
// non-extractable and kept in the same record: the key cannot be exported through the Web Crypto
// API, but script running in the page can still use it to decrypt, and a copy of the browser
// profile may contain it (THREAT-MODEL T28, 7.2). The user id is the AES-GCM additional data, so
// a record decrypts only under its own id.
//
// A save never touches another user's record. Saving again for the same user is accepted only
// with the same seed bytes; a different seed for one user is a reset or a rotation, which goes
// through replaceIdentitySeedFrom (change-store.ts) instead, and is refused. Signing out keeps
// the records.

const DB_NAME = 'sn-identity';
export const STORE = 'seeds';
// SEED_BYTES, SeedRecord, STORE, done, openDb, readRecord, writeRecord, recordsWithPrefix and
// open are exported for change-store.ts only, which keeps the identity change records apart so the sign up routes do not load them.
export const SEED_BYTES = 32;

export type SeedRecord = { key: CryptoKey; iv: Uint8Array<ArrayBuffer>; data: ArrayBuffer };

export type StoreErrorKind = 'unavailable' | 'quota' | 'unreadable' | 'conflict';

const MESSAGES: Record<StoreErrorKind, string> = {
	unavailable: 'the browser storage for the identity seed cannot be opened',
	quota: 'the browser storage is full',
	unreadable: 'the stored identity seed cannot be decrypted',
	conflict: 'a different identity seed is already stored for this user'
};

// A failure of the store. The message names the kind of failure, never a value.
export class IdentityStoreError extends Error {
	kind: StoreErrorKind;
	constructor(kind: StoreErrorKind) {
		super(MESSAGES[kind]);
		this.name = 'IdentityStoreError';
		this.kind = kind;
	}
}

// What the user is told for each kind.
export function storeErrorSentence(kind: StoreErrorKind): string {
	switch (kind) {
		case 'unavailable':
			return 'This browser does not let the app store data, for example in a private window.';
		case 'quota':
			return 'This browser has no space left for the app.';
		case 'unreadable':
			return 'The chat identity stored in this browser cannot be read.';
		case 'conflict':
			return 'A different chat identity is already stored in this browser for your account.';
	}
}

export function done<T>(req: IDBRequest<T>): Promise<T> {
	return new Promise((resolve, reject) => {
		req.onsuccess = () => resolve(req.result);
		req.onerror = () => reject(req.error);
	});
}

export async function openDb(): Promise<IDBDatabase> {
	if (typeof indexedDB === 'undefined') throw new IdentityStoreError('unavailable');
	try {
		const req = indexedDB.open(DB_NAME, 1);
		req.onupgradeneeded = () => req.result.createObjectStore(STORE);
		return await done(req);
	} catch {
		throw new IdentityStoreError('unavailable');
	}
}

export async function readRecord(userId: string): Promise<SeedRecord | undefined> {
	const db = await openDb();
	try {
		return (await done(db.transaction(STORE, 'readonly').objectStore(STORE).get(userId))) as
			SeedRecord | undefined;
	} catch {
		throw new IdentityStoreError('unavailable');
	} finally {
		db.close();
	}
}

export async function open(userId: string, record: SeedRecord): Promise<Uint8Array> {
	try {
		const seed = await crypto.subtle.decrypt(
			{ name: 'AES-GCM', iv: record.iv, additionalData: new TextEncoder().encode(userId) },
			record.key,
			record.data
		);
		return new Uint8Array(seed);
	} catch {
		throw new IdentityStoreError('unreadable');
	}
}

function same(a: Uint8Array, b: Uint8Array): boolean {
	return a.length === b.length && a.every((byte, i) => byte === b[i]);
}

export async function identitySeed(userId: string): Promise<Uint8Array | null> {
	const record = await readRecord(userId);
	return record ? open(userId, record) : null;
}

export async function saveIdentitySeed(userId: string, seed: Uint8Array): Promise<void> {
	if (seed.length !== SEED_BYTES) throw new RangeError('the identity seed must be 32 bytes');
	const existing = await readRecord(userId);
	if (existing) {
		const stored = await open(userId, existing);
		const equal = same(stored, seed);
		stored.fill(0);
		if (equal) return;
		throw new IdentityStoreError('conflict');
	}
	const key = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, [
		'encrypt',
		'decrypt'
	]);
	const iv = crypto.getRandomValues(new Uint8Array(12));
	const data = await crypto.subtle.encrypt(
		{ name: 'AES-GCM', iv, additionalData: new TextEncoder().encode(userId) },
		key,
		seed as BufferSource
	);
	const db = await openDb();
	try {
		const tx = db.transaction(STORE, 'readwrite');
		const written = new Promise<void>((resolve, reject) => {
			tx.oncomplete = () => resolve();
			tx.onabort = () => reject(tx.error);
		});
		// add, not put: a record written for this user since the read above is never replaced.
		tx.objectStore(STORE).add({ key, iv, data } satisfies SeedRecord, userId);
		await written;
	} catch (e) {
		if (e instanceof DOMException && e.name === 'QuotaExceededError') {
			throw new IdentityStoreError('quota');
		}
		if (e instanceof DOMException && e.name === 'ConstraintError') {
			// Another tab saved for this user in between: the same rule applies to its seed.
			return saveIdentitySeed(userId, seed);
		}
		throw new IdentityStoreError('unavailable');
	} finally {
		db.close();
	}
}

// A passkey sign up whose finish was sent but whose outcome is not known keeps its identity here
// until a sign in as the minted user id completes it, an answer proves no account was made, or
// 30 days pass (DECISIONS Revision 33). The record sits under `pending:<user id>` in the same
// store, sealed as a seed is: the 32 seed bytes then the recovery key, under its own key, with
// the record's name as the additional data. Only the time it was written is in the clear.
export type PendingIdentity = { seed: Uint8Array; recoveryKey: string; at: number };

type PendingRecord = SeedRecord & { at: number };

const PENDING = 'pending:';

export async function writeRecord(
	name: string,
	value: unknown,
	mode: 'put' | 'add' = 'put'
): Promise<void> {
	const db = await openDb();
	try {
		const tx = db.transaction(STORE, 'readwrite');
		const written = new Promise<void>((resolve, reject) => {
			tx.oncomplete = () => resolve();
			tx.onabort = () => reject(tx.error);
		});
		if (value === undefined) tx.objectStore(STORE).delete(name);
		else if (mode === 'add') tx.objectStore(STORE).add(value, name);
		else tx.objectStore(STORE).put(value, name);
		await written;
	} catch (e) {
		if (e instanceof DOMException && e.name === 'QuotaExceededError') {
			throw new IdentityStoreError('quota');
		}
		if (e instanceof DOMException && e.name === 'ConstraintError') {
			throw new IdentityStoreError('conflict');
		}
		throw new IdentityStoreError('unavailable');
	} finally {
		db.close();
	}
}

export async function savePendingIdentity(
	userId: string,
	seed: Uint8Array,
	recoveryKey: string,
	at = Date.now()
): Promise<void> {
	if (seed.length !== SEED_BYTES) throw new RangeError('the identity seed must be 32 bytes');
	const name = PENDING + userId;
	const key = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, [
		'encrypt',
		'decrypt'
	]);
	const iv = crypto.getRandomValues(new Uint8Array(12));
	const plain = new Uint8Array([...seed, ...new TextEncoder().encode(recoveryKey)]);
	try {
		const data = await crypto.subtle.encrypt(
			{ name: 'AES-GCM', iv, additionalData: new TextEncoder().encode(name) },
			key,
			plain
		);
		await writeRecord(name, { key, iv, data, at } satisfies PendingRecord);
	} finally {
		plain.fill(0);
	}
}

export async function pendingIdentity(userId: string): Promise<PendingIdentity | null> {
	const name = PENDING + userId;
	const record = (await readRecord(name)) as PendingRecord | undefined;
	if (!record) return null;
	const plain = await open(name, record);
	const out = {
		seed: plain.slice(0, SEED_BYTES),
		recoveryKey: new TextDecoder().decode(plain.subarray(SEED_BYTES)),
		at: record.at
	};
	plain.fill(0);
	return out;
}

export function dropPendingIdentity(userId: string): Promise<void> {
	return writeRecord(PENDING + userId, undefined);
}

// Every record whose name starts with `prefix`, with its name; change-store.ts reads its records
// with it too.
export async function recordsWithPrefix(prefix: string): Promise<[string, unknown][]> {
	const db = await openDb();
	try {
		const store = db.transaction(STORE, 'readonly').objectStore(STORE);
		// Both requests are made before either answers, as the transaction may end in between.
		const [keys, values] = await Promise.all([done(store.getAllKeys()), done(store.getAll())]);
		return keys.flatMap((k, i): [string, unknown][] =>
			typeof k === 'string' && k.startsWith(prefix) ? [[k, values[i]]] : []
		);
	} catch {
		throw new IdentityStoreError('unavailable');
	} finally {
		db.close();
	}
}

// The user ids with a pending record, and when each was written.
export async function pendingIdentities(): Promise<{ userId: string; at: number }[]> {
	return (await recordsWithPrefix(PENDING)).map(([k, v]) => ({
		userId: k.slice(PENDING.length),
		at: (v as PendingRecord).at
	}));
}
