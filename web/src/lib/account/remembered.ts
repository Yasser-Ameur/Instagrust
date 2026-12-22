// The server has no route that lists a person's exports, so this browser keeps the id of the one it
// asked for, per account, and reads it back when the page opens again. An id alone opens nothing:
// every read of an export needs the session of its owner.

type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

const key = (userId: string) => `sn-export-${userId}`;

function defaultStore(): Store | null {
	try {
		return typeof localStorage === 'undefined' ? null : localStorage;
	} catch {
		return null;
	}
}

export function recallExport(userId: string, store: Store | null = defaultStore()): string | null {
	try {
		const id = store?.getItem(key(userId)) ?? null;
		return id !== null && /^\d{1,19}$/.test(id) ? id : null;
	} catch {
		return null;
	}
}

export function rememberExport(
	userId: string,
	id: string,
	store: Store | null = defaultStore()
): void {
	try {
		store?.setItem(key(userId), id);
	} catch {
		// A browser that keeps nothing asks the server again next time, and meets its 409.
	}
}

export function forgetExport(userId: string, store: Store | null = defaultStore()): void {
	try {
		store?.removeItem(key(userId));
	} catch {
		// Nothing to forget.
	}
}
