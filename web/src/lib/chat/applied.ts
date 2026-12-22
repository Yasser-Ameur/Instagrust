// The commits this device applied, kept in the same stored value as the MLS state (DECISIONS
// Revision 69). A commit that comes again is "already applied" only when
// its digest is in this list: the epoch in the envelope is written by the server and proves
// nothing. The list is saved in one write with the state it describes, so a page that dies can
// never leave the state past a commit with the list not knowing it.
//
// The stored value is a marker, the length of the list's JSON, the JSON, then the module's state.
// A value without the marker is a state saved before the list existed and reads as an empty list.

// A device keeps the last digests of each group it holds, enough for any redelivery of a page.
export const APPLIED_KEPT = 64;

const MARKER = new Uint8Array([0, 0x73, 0x6e, 0x6d, 0x6c, 0x73, 0x32, 0]);

export class Applied {
	private readonly lists: Record<string, string[]>;
	constructor(lists: Record<string, string[]> = {}) {
		this.lists = lists;
	}
	has(group: string, digest: string): boolean {
		return this.lists[group]?.includes(digest) ?? false;
	}
	add(group: string, digest: string): void {
		const list = (this.lists[group] ??= []);
		if (!list.includes(digest)) list.push(digest);
		if (list.length > APPLIED_KEPT) list.splice(0, list.length - APPLIED_KEPT);
	}
	// Forgets the groups the state no longer holds.
	keepOnly(held: (group: string) => boolean): void {
		for (const group of Object.keys(this.lists)) if (!held(group)) delete this.lists[group];
	}
	toJSON(): Record<string, string[]> {
		return this.lists;
	}
}

export function packState(state: Uint8Array, applied: Applied): Uint8Array {
	const json = new TextEncoder().encode(JSON.stringify(applied.toJSON()));
	const out = new Uint8Array(MARKER.length + 4 + json.length + state.length);
	out.set(MARKER, 0);
	new DataView(out.buffer).setUint32(MARKER.length, json.length);
	out.set(json, MARKER.length + 4);
	out.set(state, MARKER.length + 4 + json.length);
	return out;
}

export function unpackState(bytes: Uint8Array): { state: Uint8Array; applied: Applied } {
	const marked = bytes.length >= MARKER.length + 4 && MARKER.every((b, i) => bytes[i] === b);
	if (!marked) return { state: bytes, applied: new Applied() };
	const length = new DataView(bytes.buffer, bytes.byteOffset).getUint32(MARKER.length);
	const start = MARKER.length + 4;
	let lists: Record<string, string[]> = {};
	try {
		const parsed: unknown = JSON.parse(
			new TextDecoder().decode(bytes.slice(start, start + length))
		);
		if (parsed && typeof parsed === 'object') lists = parsed as Record<string, string[]>;
	} catch {
		// A list that cannot be read is an empty one: a redelivered commit is then processed.
	}
	return { state: bytes.slice(start + length), applied: new Applied(lists) };
}

// The digest of a commit as the server delivers it (SHA-256 of the message text, in hex).
export async function digestOf(message: string): Promise<string> {
	const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(message));
	return Array.from(new Uint8Array(hash), (b) => b.toString(16).padStart(2, '0')).join('');
}
