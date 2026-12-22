// Which stories the viewer has opened, kept on this device: the server sends no seen flag, so a
// tray entry is seen once the time of its latest story is no later than the time recorded when
// its stories were last opened. Storage that is missing or full just means every ring is new.

const KEY = 'stories-seen';

export type Seen = Record<string, string>;

export function readSeen(storage: Pick<Storage, 'getItem'> | undefined = safeStorage()): Seen {
	try {
		const raw = storage?.getItem(KEY);
		const parsed: unknown = raw ? JSON.parse(raw) : {};
		if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
		return Object.fromEntries(
			Object.entries(parsed).filter((e): e is [string, string] => typeof e[1] === 'string')
		);
	} catch {
		return {};
	}
}

// Records the opening and returns the new map; the old map is not changed.
export function markSeen(
	seen: Seen,
	userId: string,
	latest: string,
	storage: Pick<Storage, 'setItem'> | undefined = safeStorage()
): Seen {
	const next = { ...seen, [userId]: latest };
	try {
		storage?.setItem(KEY, JSON.stringify(next));
	} catch {
		// Kept for this visit only.
	}
	return next;
}

export function isSeen(seen: Seen, userId: string, latest: string): boolean {
	const at = seen[userId];
	if (!at) return false;
	const then = Date.parse(at);
	const now = Date.parse(latest);
	return Number.isFinite(then) && Number.isFinite(now) && now <= then;
}

function safeStorage(): Storage | undefined {
	try {
		return typeof localStorage === 'undefined' ? undefined : localStorage;
	} catch {
		return undefined;
	}
}
