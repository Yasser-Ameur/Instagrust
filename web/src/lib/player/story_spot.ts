// Where the reader was in a user's stories, kept across a full page load of the same page: the
// player's last resort when its code cannot be loaded (LazyPlayer) comes back to the story the
// reader was on, not the first. The reader's own reload does the same.

type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

const KEY = 'story-spot';
let taken = false;

// Kept as the page goes away. Storage that throws keeps nothing.
export function keepSpot(store: () => Store, path: string, at: number): void {
	try {
		store().setItem(KEY, JSON.stringify({ path, at }));
	} catch {
		// Nothing is kept: the stories start at the first.
	}
}

// The story to start at: the one kept, for the first stories page this document shows and only
// when the document is a reload of that page (`reloadOf`, its path, or null). Read once, then
// forgotten, so a later visit starts at the first story.
export function takeSpot(store: () => Store, path: string, reloadOf: string | null): number {
	if (taken) return 0;
	taken = true;
	try {
		const s = store();
		const kept: unknown = JSON.parse(s.getItem(KEY) ?? 'null');
		s.removeItem(KEY);
		if (reloadOf !== path || typeof kept !== 'object' || kept === null) return 0;
		const { path: was, at } = kept as { path?: unknown; at?: unknown };
		return was === path && Number.isInteger(at) ? (at as number) : 0;
	} catch {
		return 0;
	}
}

// The path of this document when it was a reload, else null.
export function reloadOf(entries: PerformanceEntryList): string | null {
	const entry = entries[0] as PerformanceNavigationTiming | undefined;
	return entry?.type === 'reload' ? new URL(entry.name).pathname : null;
}
