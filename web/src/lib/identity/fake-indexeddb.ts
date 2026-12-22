// An in-memory stand in for the part of IndexedDB that store.ts uses, for tests in Node, which
// has no IndexedDB. Values are copied with structuredClone on the way in and out, as IndexedDB
// does, so a CryptoKey keeps its extractable flag and usages. Requests and transactions settle
// on a later task, like the real API, and readwrite transactions run one after another, as
// IndexedDB runs overlapping ones. `failWrites` makes every write fail with that error, as a
// full disk does with QuotaExceededError.

// Whether `needle` appears anywhere in `haystack`.
export function containsBytes(haystack: Uint8Array, needle: Uint8Array): boolean {
	outer: for (let i = 0; i + needle.length <= haystack.length; i++) {
		for (let j = 0; j < needle.length; j++) if (haystack[i + j] !== needle[j]) continue outer;
		return true;
	}
	return false;
}

// Every byte string inside a stored value: typed arrays, buffers, and strings as UTF-8.
export function bytesOf(value: unknown): Uint8Array[] {
	if (value instanceof Uint8Array) return [value];
	if (value instanceof ArrayBuffer) return [new Uint8Array(value)];
	if (typeof value === 'string') return [new TextEncoder().encode(value)];
	if (typeof value === 'object' && value !== null && !(value instanceof CryptoKey))
		return Object.values(value).flatMap(bytesOf);
	return [];
}

type Handler = ((this: unknown, ev: Event) => unknown) | null;

class FakeRequest<T> {
	result!: T;
	error: DOMException | null = null;
	onsuccess: Handler = null;
	onerror: Handler = null;
	onupgradeneeded: Handler = null;
	onblocked: Handler = null;
}

class FakeStore {
	constructor(
		private readonly data: Map<IDBValidKey, unknown>,
		private readonly tx: FakeTransaction
	) {}

	get(key: IDBValidKey): FakeRequest<unknown> {
		const req = new FakeRequest<unknown>();
		this.tx.pending++;
		this.tx.later(() => {
			const value = this.data.get(key);
			req.result = value === undefined ? undefined : structuredClone(value);
			req.onsuccess?.call(req, new Event('success'));
			this.tx.settle();
		});
		return req;
	}

	getAllKeys(): FakeRequest<IDBValidKey[]> {
		return this.read(() => [...this.data.keys()]);
	}

	getAll(): FakeRequest<unknown[]> {
		return this.read(() => [...this.data.values()].map((v) => structuredClone(v)));
	}

	private read<T>(answer: () => T): FakeRequest<T> {
		const req = new FakeRequest<T>();
		this.tx.pending++;
		this.tx.later(() => {
			req.result = answer();
			req.onsuccess?.call(req, new Event('success'));
			this.tx.settle();
		});
		return req;
	}

	delete(key: IDBValidKey): FakeRequest<undefined> {
		if (this.tx.mode !== 'readwrite') throw new DOMException('read only', 'ReadOnlyError');
		const req = new FakeRequest<undefined>();
		this.tx.deletes.push(key);
		this.tx.pending++;
		this.tx.later(() => {
			req.onsuccess?.call(req, new Event('success'));
			this.tx.settle();
		});
		return req;
	}

	add(value: unknown, key: IDBValidKey): FakeRequest<IDBValidKey> {
		return this.write(value, key, true);
	}

	put(value: unknown, key: IDBValidKey): FakeRequest<IDBValidKey> {
		return this.write(value, key, false);
	}

	private write(value: unknown, key: IDBValidKey, add: boolean): FakeRequest<IDBValidKey> {
		if (this.tx.mode !== 'readwrite') throw new DOMException('read only', 'ReadOnlyError');
		const req = new FakeRequest<IDBValidKey>();
		const failure =
			this.tx.failWrites ??
			(add && (this.data.has(key) || this.tx.writes.some(([k]) => k === key))
				? new DOMException('key exists', 'ConstraintError')
				: null);
		if (!failure) this.tx.writes.push([key, structuredClone(value)]);
		this.tx.pending++;
		this.tx.later(() => {
			if (failure) {
				req.error = failure;
				req.onerror?.call(req, new Event('error'));
				this.tx.fail(failure);
				return;
			}
			req.result = key;
			req.onsuccess?.call(req, new Event('success'));
			this.tx.settle();
		});
		return req;
	}
}

class FakeTransaction {
	pending = 0;
	completed = false;
	writes: [IDBValidKey, unknown][] = [];
	deletes: IDBValidKey[] = [];
	oncomplete: Handler = null;
	onerror: Handler = null;
	onabort: Handler = null;
	error: DOMException | null = null;

	// Resolves once this transaction completed or aborted.
	readonly finished: Promise<void>;
	private end!: () => void;

	constructor(
		private readonly data: Map<IDBValidKey, unknown>,
		readonly mode: IDBTransactionMode,
		readonly failWrites: DOMException | null,
		// The readwrite transaction before this one, which this one waits for.
		private readonly ready: Promise<void> = Promise.resolve()
	) {
		this.finished = new Promise((resolve) => (this.end = resolve));
		// A transaction with no request completes on its own.
		this.completeWhenIdle();
	}

	// Runs `fn` on a later task, once the transactions before this one are done.
	later(fn: () => void): void {
		void this.ready.then(() => setTimeout(fn));
	}

	abort(): void {
		this.fail(new DOMException('aborted', 'AbortError'));
	}

	objectStore(): FakeStore {
		return new FakeStore(this.data, this);
	}

	// One request of this transaction finished.
	settle(): void {
		this.pending--;
		this.completeWhenIdle();
	}

	// A failed request aborts the whole transaction: nothing it wrote is kept.
	fail(error: DOMException): void {
		if (this.completed) return;
		this.completed = true;
		this.error = error;
		this.writes = [];
		this.deletes = [];
		this.onerror?.call(this, new Event('error'));
		this.onabort?.call(this, new Event('abort'));
		this.end();
	}

	completeWhenIdle(): void {
		this.later(() => {
			if (this.pending > 0 || this.completed) return;
			this.completed = true;
			for (const [key, value] of this.writes) this.data.set(key, value);
			for (const key of this.deletes) this.data.delete(key);
			this.oncomplete?.call(this, new Event('complete'));
			this.end();
		});
	}
}

class FakeDatabase {
	constructor(
		readonly stores: Map<string, Map<IDBValidKey, unknown>>,
		private readonly owner: FakeIndexedDB
	) {}

	get objectStoreNames(): { contains(name: string): boolean } {
		return { contains: (name: string) => this.stores.has(name) };
	}

	createObjectStore(name: string): void {
		this.stores.set(name, new Map());
	}

	transaction(name: string, mode: IDBTransactionMode = 'readonly'): FakeTransaction {
		const data = this.stores.get(name);
		if (!data) throw new DOMException(`no store ${name}`, 'NotFoundError');
		if (mode !== 'readwrite') return new FakeTransaction(data, mode, this.owner.failWrites);
		const tx = new FakeTransaction(data, mode, this.owner.failWrites, this.owner.writing);
		this.owner.writing = tx.finished;
		return tx;
	}

	close(): void {}
}

export class FakeIndexedDB {
	readonly databases = new Map<string, { version: number; db: FakeDatabase }>();
	failWrites: DOMException | null = null;
	// The end of the last readwrite transaction opened.
	writing: Promise<void> = Promise.resolve();

	open(name: string, version = 1): FakeRequest<FakeDatabase> {
		const req = new FakeRequest<FakeDatabase>();
		setTimeout(() => {
			let entry = this.databases.get(name);
			const upgrade = !entry || entry.version < version;
			if (!entry) {
				entry = { version, db: new FakeDatabase(new Map(), this) };
				this.databases.set(name, entry);
			}
			entry.version = Math.max(entry.version, version);
			req.result = entry.db;
			if (upgrade) req.onupgradeneeded?.call(req, new Event('upgradeneeded'));
			req.onsuccess?.call(req, new Event('success'));
		});
		return req;
	}

	// The raw records of every store, keyed by their IndexedDB key, for tests that look for
	// secrets at rest or tamper with a record.
	records(): Map<IDBValidKey, unknown> {
		const out = new Map<IDBValidKey, unknown>();
		for (const { db } of this.databases.values())
			for (const store of db.stores.values()) for (const [k, v] of store) out.set(k, v);
		return out;
	}

	// Replaces a raw record in whichever store holds it.
	setRecord(key: IDBValidKey, value: unknown): void {
		for (const { db } of this.databases.values())
			for (const store of db.stores.values()) if (store.has(key)) store.set(key, value);
	}

	allValues(): unknown[] {
		return [...this.records().values()];
	}
}
