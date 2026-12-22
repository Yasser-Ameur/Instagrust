// The chat store: what this browser keeps of the user's chat, in IndexedDB (DESIGN 4.10.2,
// THREAT-MODEL 7.2). Every record is sealed with AES-GCM under one key per user, which WebCrypto
// makes non-extractable and IndexedDB keeps beside the records: script in the page can still use
// the key to decrypt, as the identity seed store's comment says, but it cannot read the key out,
// and a copy of the records alone opens nothing. The record's user id and name are the additional
// data, so a record opens only under its own name.
//
// Where the browser can do it, a second layer wraps the first: a key derived from the WebAuthn PRF
// output of a credential made for the purpose (prf.ts). A record carries `outer` when it is wrapped,
// so a store can hold both kinds while records are re-sealed one by one.
//
// Every record has a version that grows with each write. `putIf` writes only when the stored
// version is the one the caller read, in one transaction: two tabs that read, change and write the
// same record (the MLS state, the pins) never overwrite each other, whether or not the browser has
// Web Locks. The loser reads again and redoes its change.

const DB_NAME = 'sn-chat';
const META = 'meta';
const RECORDS = 'records';

export type ChatStoreErrorKind = 'unavailable' | 'quota' | 'unreadable' | 'locked' | 'closed';

const MESSAGES: Record<ChatStoreErrorKind, string> = {
	unavailable: 'the browser storage for the chat cannot be opened',
	quota: 'the browser storage is full',
	unreadable: 'a stored chat record cannot be decrypted',
	locked: 'the stored chat records are locked with a passkey that was not given',
	closed: 'the chat store was closed, so nothing more is written through it'
};

// A failure of the store. The message names the kind of failure, never a value.
export class ChatStoreError extends Error {
	kind: ChatStoreErrorKind;
	constructor(kind: ChatStoreErrorKind) {
		super(MESSAGES[kind]);
		this.name = 'ChatStoreError';
		this.kind = kind;
	}
}

// What the user is told for each kind.
export function chatStoreSentence(kind: ChatStoreErrorKind): string {
	switch (kind) {
		case 'unavailable':
			return 'This browser does not let the app store chats, for example in a private window.';
		case 'quota':
			return 'This browser has no space left for your chats.';
		case 'unreadable':
			return 'The chats stored in this browser cannot be read.';
		case 'locked':
			return 'The chats stored in this browser are locked with a passkey. Use that passkey to open them.';
		case 'closed':
			return 'The chat was closed before this finished. Open it again.';
	}
}

// The second layer: a key from the PRF of a credential. `enroll` makes the credential and the
// key, null when the browser or the authenticator cannot do it; `unlock` derives the key again
// from the credential the store remembers, null when it could not.
export type PrfProvider = {
	enroll(userId: string): Promise<{ credentialId: ArrayBuffer; key: CryptoKey } | null>;
	unlock(credentialId: ArrayBuffer): Promise<CryptoKey | null>;
};

export type ChatStore = {
	readonly userId: string;
	// The bytes of a record, or null when there is none.
	get(name: string): Promise<Uint8Array | null>;
	// The bytes with the version a later `putIf` must name.
	read(name: string): Promise<{ bytes: Uint8Array; version: number } | null>;
	// Writes over whatever is there.
	put(name: string, bytes: Uint8Array): Promise<void>;
	// Writes only when the record is still at `version` (null: when there is none yet); false
	// when another tab wrote first.
	putIf(name: string, bytes: Uint8Array, version: number | null): Promise<boolean>;
	remove(name: string): Promise<void>;
	// Ends this store's life: it writes nothing more, and a write already under way is dropped and
	// refused. Whoever opened the store closes it when the user signs out or another user signs
	// in, so no late write lands in a database that now belongs to someone else.
	close(): void;
	// Whether the records are wrapped with a passkey.
	wrapped(): boolean;
	// Wraps every record with the PRF of a new credential; false when the browser cannot.
	wrapWithPrf(prf: PrfProvider): Promise<boolean>;
};

type Sealed = { iv: Uint8Array<ArrayBuffer>; data: ArrayBuffer; outer?: Uint8Array<ArrayBuffer> };
type Stored = Sealed & { version: number };

type Layers = { key: CryptoKey; outer: CryptoKey | null };

function done<T>(req: IDBRequest<T>): Promise<T> {
	return new Promise((resolve, reject) => {
		req.onsuccess = () => resolve(req.result);
		req.onerror = () => reject(req.error);
	});
}

async function openDb(): Promise<IDBDatabase> {
	if (typeof indexedDB === 'undefined') throw new ChatStoreError('unavailable');
	try {
		const req = indexedDB.open(DB_NAME, 1);
		req.onupgradeneeded = () => {
			req.result.createObjectStore(META);
			req.result.createObjectStore(RECORDS);
		};
		return await done(req);
	} catch {
		throw new ChatStoreError('unavailable');
	}
}

function fail(e: unknown): ChatStoreError {
	if (e instanceof ChatStoreError) return e;
	if (e instanceof DOMException && e.name === 'QuotaExceededError')
		return new ChatStoreError('quota');
	return new ChatStoreError('unavailable');
}

// One transaction on one store, the db closed after it.
async function inTx<T>(
	store: string,
	mode: IDBTransactionMode,
	work: (objects: IDBObjectStore, finish: (value: T) => void) => void
): Promise<T> {
	const db = await openDb();
	try {
		return await new Promise<T>((resolve, reject) => {
			const tx = db.transaction(store, mode);
			let result: T;
			tx.oncomplete = () => resolve(result);
			tx.onabort = () => reject(tx.error);
			work(tx.objectStore(store), (value) => (result = value));
		});
	} catch (e) {
		throw fail(e);
	} finally {
		db.close();
	}
}

const aad = (userId: string, name: string) => new TextEncoder().encode(`${userId}:${name}`);
const aadOuter = (userId: string, name: string) =>
	new TextEncoder().encode(`${userId}:${name}#prf`);

async function seal(
	layers: Layers,
	userId: string,
	name: string,
	plain: Uint8Array
): Promise<Sealed> {
	const iv = crypto.getRandomValues(new Uint8Array(12));
	let data = await crypto.subtle.encrypt(
		{ name: 'AES-GCM', iv, additionalData: aad(userId, name) },
		layers.key,
		plain as BufferSource
	);
	if (!layers.outer) return { iv, data };
	const outer = crypto.getRandomValues(new Uint8Array(12));
	data = await crypto.subtle.encrypt(
		{ name: 'AES-GCM', iv: outer, additionalData: aadOuter(userId, name) },
		layers.outer,
		data
	);
	return { iv, data, outer };
}

async function open(
	layers: Layers,
	userId: string,
	name: string,
	record: Sealed
): Promise<Uint8Array> {
	try {
		let data = record.data;
		if (record.outer) {
			if (!layers.outer) throw new ChatStoreError('locked');
			data = await crypto.subtle.decrypt(
				{ name: 'AES-GCM', iv: record.outer, additionalData: aadOuter(userId, name) },
				layers.outer,
				data
			);
		}
		const plain = await crypto.subtle.decrypt(
			{ name: 'AES-GCM', iv: record.iv, additionalData: aad(userId, name) },
			layers.key,
			data
		);
		return new Uint8Array(plain);
	} catch (e) {
		throw e instanceof ChatStoreError ? e : new ChatStoreError('unreadable');
	}
}

// The user's key, made once: two tabs that make one at the same time end with the first's.
async function userKey(userId: string): Promise<CryptoKey> {
	const name = `key:${userId}`;
	const existing = await inTx<CryptoKey | undefined>(META, 'readonly', (s, finish) => {
		const req = s.get(name);
		req.onsuccess = () => finish((req.result as { key: CryptoKey } | undefined)?.key);
	});
	if (existing) return existing;
	// The key is made non-extractable; store_key_not_extractable.test.ts fails if that changes.
	const key = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, [
		'encrypt',
		'decrypt'
	]);
	// Read and write in one transaction: the key that is there first is the one every tab uses.
	return inTx<CryptoKey>(META, 'readwrite', (s, finish) => {
		const req = s.get(name);
		req.onsuccess = () => {
			const held = (req.result as { key: CryptoKey } | undefined)?.key;
			if (held) finish(held);
			else {
				s.put({ key }, name);
				finish(key);
			}
		};
	});
}

async function prfCredential(userId: string): Promise<ArrayBuffer | null> {
	return inTx<ArrayBuffer | null>(META, 'readonly', (s, finish) => {
		const req = s.get(`prf:${userId}`);
		req.onsuccess = () =>
			finish((req.result as { credentialId: ArrayBuffer } | undefined)?.credentialId ?? null);
	});
}

export async function openStore(
	userId: string,
	options: { prf?: PrfProvider | null } = {}
): Promise<ChatStore> {
	const layers: Layers = { key: await userKey(userId), outer: null };
	const credential = await prfCredential(userId);
	if (credential) {
		layers.outer = (await options.prf?.unlock(credential)) ?? null;
		if (!layers.outer) throw new ChatStoreError('locked');
	}
	const recordName = (name: string) => `${userId}:${name}`;
	let closed = false;
	const refuseWhenClosed = () => {
		if (closed) throw new ChatStoreError('closed');
	};

	async function load(name: string): Promise<Stored | undefined> {
		return inTx<Stored | undefined>(RECORDS, 'readonly', (s, finish) => {
			const req = s.get(recordName(name));
			req.onsuccess = () => finish(req.result as Stored | undefined);
		});
	}

	// Writes `sealed` when `expect` holds, as one transaction: read, compare, write.
	async function write(
		name: string,
		sealed: Sealed,
		expect: number | null | 'any'
	): Promise<boolean> {
		refuseWhenClosed();
		const written = await inTx<boolean>(RECORDS, 'readwrite', (s, finish) => {
			const get = s.get(recordName(name));
			get.onsuccess = () => {
				const held = get.result as Stored | undefined;
				// Closed while the transaction was waiting: nothing is written.
				if (closed) {
					finish(false);
					return;
				}
				if (expect !== 'any' && (held?.version ?? null) !== expect) {
					finish(false);
					return;
				}
				s.put({ ...sealed, version: (held?.version ?? 0) + 1 } satisfies Stored, recordName(name));
				finish(true);
			};
		});
		refuseWhenClosed();
		return written;
	}

	const store: ChatStore = {
		userId,
		async read(name) {
			const record = await load(name);
			if (!record) return null;
			return { bytes: await open(layers, userId, name, record), version: record.version };
		},
		async get(name) {
			return (await store.read(name))?.bytes ?? null;
		},
		async put(name, bytes) {
			await write(name, await seal(layers, userId, name, bytes), 'any');
		},
		putIf(name, bytes, version) {
			return seal(layers, userId, name, bytes).then((sealed) => write(name, sealed, version));
		},
		close() {
			closed = true;
		},
		async remove(name) {
			refuseWhenClosed();
			await inTx<void>(RECORDS, 'readwrite', (s, finish) => {
				s.delete(recordName(name));
				finish();
			});
		},
		wrapped: () => layers.outer !== null,
		async wrapWithPrf(prf) {
			refuseWhenClosed();
			if (layers.outer) return true;
			const made = await prf.enroll(userId);
			if (!made) return false;
			const first = await inTx<boolean>(META, 'readwrite', (s, finish) => {
				const req = s.get(`prf:${userId}`);
				req.onsuccess = () => {
					if (req.result) finish(false);
					else {
						s.put({ credentialId: made.credentialId }, `prf:${userId}`);
						finish(true);
					}
				};
			});
			// Another tab enrolled first; this tab does not wrap on top of it.
			if (!first) return false;
			layers.outer = made.key;
			// Every record still in one layer is sealed again, one at a time, each only while it is
			// still the version that was read. A tab that opened before this wrote its records in one
			// layer: they stay readable by every tab, and the next wrap seals them.
			const keys = await inTx<IDBValidKey[]>(RECORDS, 'readonly', (s, finish) => {
				const req = s.getAllKeys();
				req.onsuccess = () => finish(req.result);
			});
			const prefix = `${userId}:`;
			for (const k of keys) {
				if (typeof k !== 'string' || !k.startsWith(prefix)) continue;
				const name = k.slice(prefix.length);
				for (let attempt = 0; attempt < 5; attempt++) {
					const record = await load(name);
					if (!record || record.outer) break;
					const plain = await open({ key: layers.key, outer: null }, userId, name, record);
					if (await write(name, await seal(layers, userId, name, plain), record.version)) break;
				}
			}
			return true;
		}
	};
	return store;
}
