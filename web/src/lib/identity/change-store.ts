// The records of an identity change (DECISIONS Revision 46), kept apart from store.ts so the
// sign up routes, which only save a seed, do not load them: the replace of a user's seed record
// after a change landed, and the record of a change sent and not yet settled.

import {
	IdentityStoreError,
	SEED_BYTES,
	open,
	STORE,
	done,
	openDb,
	readRecord,
	recordsWithPrefix,
	writeRecord,
	type SeedRecord
} from './store.ts';

// Runs `work` in one readwrite transaction: what it reads and what it writes commit together,
// and an error it throws aborts the transaction and is thrown again. `work` may only wait on
// requests of `store` (through `ask`), or the transaction ends early.
async function readwrite<T>(
	work: (store: IDBObjectStore, ask: <R>(req: IDBRequest<R>) => Promise<R>) => Promise<T>
): Promise<T> {
	const db = await openDb();
	try {
		const tx = db.transaction(STORE, 'readwrite');
		const written = new Promise<void>((resolve, reject) => {
			tx.oncomplete = () => resolve();
			tx.onabort = () => reject(tx.error);
		});
		let out: T;
		try {
			out = await work(tx.objectStore(STORE), done);
		} catch (e) {
			written.catch(() => {});
			try {
				tx.abort();
			} catch {
				// Already over.
			}
			throw e;
		}
		await written;
		return out;
	} catch (e) {
		if (e instanceof DOMException && e.name === 'QuotaExceededError') {
			throw new IdentityStoreError('quota');
		}
		if (e instanceof DOMException && e.name === 'ConstraintError') {
			throw new IdentityStoreError('conflict');
		}
		if (e instanceof Error && !(e instanceof DOMException)) throw e;
		throw new IdentityStoreError('unavailable');
	} finally {
		db.close();
	}
}

// A user's record after a rotation or a reset (DESIGN 4.10.2): the seed of the change record
// `name`, sealed as a save seals it, under the user id alone, so no other record is touched. The
// check that the record is still there and the write are one transaction; with the record gone
// (another tab settled it) nothing is written and this returns false. Writing the same seed
// again changes nothing that matters. Only change.ts calls this, once a read of the server just
// before showed the record's key (DECISIONS Revision 46).
export async function replaceIdentitySeedFrom(
	name: string,
	userId: string,
	seed: Uint8Array
): Promise<boolean> {
	if (seed.length !== SEED_BYTES) throw new RangeError('the identity seed must be 32 bytes');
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
	return readwrite(async (store, ask) => {
		if ((await ask(store.get(name))) === undefined) return false;
		await ask(store.put({ key, iv, data } satisfies SeedRecord, userId));
		return true;
	});
}

// An identity change sent and not yet confirmed (DECISIONS Revision 46), under
// `change:<user id>:<n>`: the new seed and its recovery key, sealed as a pending sign up is, and
// in the clear what holds no secret: the user it was made for, the kind, the new public key, the
// base it was aimed at (the seq and key the server held) and the request to send again. A user
// may hold more than one: a reset that supersedes a change the server keeps refusing gets its own
// record aimed at the same base. Each is written before its request leaves, with add, never over
// another record, and each ends only once the server holds its key (the change landed) or has
// moved past its base to another key (it can no longer land), never on the strength of an answer
// alone. Records set aside go to `change-aside:<user id>:<n>`; n never repeats among either.
export type IdentityChangeBase = { seq: number; key: string };

export type IdentityChange = {
	userId: string;
	kind: 'rotate' | 'reset';
	seed: Uint8Array;
	recoveryKey: string;
	identityKey: string;
	base: IdentityChangeBase;
	request: Record<string, unknown>;
};

// The fields of a change record that are kept in the clear, readable even when the sealed part
// is not, with the record's name.
export type IdentityChangeMeta = Omit<IdentityChange, 'seed' | 'recoveryKey'> & { name: string };

type ChangeRecord = SeedRecord & Omit<IdentityChangeMeta, 'name'>;

const CHANGE = 'change:';
const ASIDE = 'change-aside:';

// The number at the end of a record name, or 0.
const number = (name: string) => Number(name.slice(name.lastIndexOf(':') + 1)) || 0;

// The user's records under `prefix`, oldest first.
async function named(prefix: string, userId: string): Promise<[string, ChangeRecord][]> {
	const records = (await recordsWithPrefix(`${prefix}${userId}:`)) as [string, ChangeRecord][];
	return records.sort((a, b) => number(a[0]) - number(b[0]));
}

// The next free number among the user's records, set aside ones included.
async function nextName(userId: string): Promise<string> {
	const names = [...(await named(CHANGE, userId)), ...(await named(ASIDE, userId))];
	return `${CHANGE}${userId}:${Math.max(0, ...names.map(([n]) => number(n))) + 1}`;
}

// Writes a new record and returns its name. One change at a time per user, Web Locks or not:
// in one transaction with the write, it refuses with `conflict` when the user holds another
// change record, except those named in `supersedes` (the stuck records a reset supersedes), or
// when another tab took the name first.
export async function saveIdentityChange(
	change: IdentityChange,
	supersedes: string[] = []
): Promise<string> {
	if (change.seed.length !== SEED_BYTES) throw new RangeError('the identity seed must be 32 bytes');
	const name = await nextName(change.userId);
	const key = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, [
		'encrypt',
		'decrypt'
	]);
	const iv = crypto.getRandomValues(new Uint8Array(12));
	const plain = new Uint8Array([...change.seed, ...new TextEncoder().encode(change.recoveryKey)]);
	try {
		const data = await crypto.subtle.encrypt(
			{ name: 'AES-GCM', iv, additionalData: new TextEncoder().encode(name) },
			key,
			plain
		);
		const record: ChangeRecord = {
			key,
			iv,
			data,
			userId: change.userId,
			kind: change.kind,
			identityKey: change.identityKey,
			base: change.base,
			request: change.request
		};
		const mine = `${CHANGE}${change.userId}:`;
		const aside = `${ASIDE}${change.userId}:`;
		await readwrite(async (store, ask) => {
			const keys = (await ask(store.getAllKeys())).map(String);
			const other = keys.some((k) => k.startsWith(mine) && !supersedes.includes(k));
			const taken = keys.some(
				(k) => (k.startsWith(mine) || k.startsWith(aside)) && number(k) >= number(name)
			);
			if (other || taken) throw new IdentityStoreError('conflict');
			await ask(store.add(record, name));
		});
	} finally {
		plain.fill(0);
	}
	return name;
}

// The clear fields of the user's change records, oldest first.
export async function identityChanges(userId: string): Promise<IdentityChangeMeta[]> {
	return (await named(CHANGE, userId)).map(([name, r]) => ({
		name,
		userId: r.userId,
		kind: r.kind,
		identityKey: r.identityKey,
		base: r.base,
		request: r.request
	}));
}

// The whole record; throws `unreadable` when its sealed part does not open.
export async function identityChange(name: string): Promise<IdentityChange | null> {
	const record = (await readRecord(name)) as ChangeRecord | undefined;
	if (!record) return null;
	const plain = await open(name, record);
	const out = {
		userId: record.userId,
		kind: record.kind,
		seed: plain.slice(0, SEED_BYTES),
		recoveryKey: new TextDecoder().decode(plain.subarray(SEED_BYTES)),
		identityKey: record.identityKey,
		base: record.base,
		request: record.request
	};
	plain.fill(0);
	return out;
}

export function dropIdentityChange(name: string): Promise<void> {
	return writeRecord(name, undefined);
}

// Moves each of the user's change records whose sealed part does not open to a new
// `change-aside:<user id>:<n>`, kept, not deleted, so a new change can start. A record set aside
// earlier is never replaced.
export async function setAsideIdentityChange(userId: string): Promise<void> {
	for (const [name, record] of await named(CHANGE, userId)) {
		try {
			(await open(name, record)).fill(0);
			continue;
		} catch (e) {
			if (!(e instanceof IdentityStoreError && e.kind === 'unreadable')) throw e;
		}
		const aside = (await nextName(userId)).replace(CHANGE, ASIDE);
		await writeRecord(aside, record, 'add');
		await writeRecord(name, undefined);
	}
}
