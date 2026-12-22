// The one rule for a group name (DESIGN 4.10.11). The name is never sent to the server: it travels
// as an MLS application message, so the sender checks it before it is encrypted and each receiver
// checks it again before it is kept. An empty name is no name.

export const MAX_NAME = 64;
// A bound on code points as well, so one grapheme cannot carry a thousand combining marks.
const MAX_CODE_POINTS = 512;

export type NameResult =
	{ ok: true; name: string | null } | { ok: false; reason: 'long' | 'control' | 'invisible' };

// Bidi embeddings, overrides and isolates, the left and right marks and the Arabic letter mark:
// what can make a name read as another one or reorder the line around it.
const BIDI = /[\u202a-\u202e\u2066-\u2069\u200e\u200f\u061c]/gu;
// C0 and C1 controls, line and paragraph separators, and a lone surrogate.
const CONTROL = /[\p{Cc}\p{Zl}\p{Zp}\p{Cs}]/u;
// Something a person can see: not white space and not an invisible format character.
const VISIBLE = /[^\s\p{Cf}]/u;

const graphemes = (s: string): number =>
	[...new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(s)].length;

export function cleanName(raw: string): NameResult {
	const name = raw.replace(BIDI, '').trim();
	if (name === '') return { ok: true, name: null };
	if (CONTROL.test(name)) return { ok: false, reason: 'control' };
	if (!VISIBLE.test(name)) return { ok: false, reason: 'invisible' };
	if (Array.from(name).length > MAX_CODE_POINTS || graphemes(name) > MAX_NAME)
		return { ok: false, reason: 'long' };
	return { ok: true, name };
}

// ---------------------------------------------------------------- the messages that carry it
//
// Two application messages inside the MLS group (DESIGN 4.10.7), never a request of their own:
//   {"v":1,"type":"group.rename","id","ts","name":s|null}            a member names the group
//   {"v":1,"type":"group.name","id","ts","name":s,"at":int,"by":s}  the current name, said again
//                                          after an add; `at` is the place of the rename that set it
// A name is kept when its place is above the place of the name already kept, so what every device
// keeps is the rename the server ordered last, whatever order the messages are read in.

export type NameState = { name: string | null; nameAt: number; nameBy: string | null };

export type NameMessage =
	{ kind: 'rename'; name: string | null } | { kind: 'sync'; name: string; at: number; by: string };

// A body that is one of the two messages: the message, 'bad' when it is one but breaks the rules,
// or null when it is something else.
export function readNameMessage(o: Record<string, unknown>): NameMessage | 'bad' | null {
	if (o.v !== 1) return null;
	if (o.type === 'group.rename') {
		if (o.name === null) return { kind: 'rename', name: null };
		if (typeof o.name !== 'string') return 'bad';
		const r = cleanName(o.name);
		return r.ok && r.name !== null ? { kind: 'rename', name: r.name } : 'bad';
	}
	if (o.type === 'group.name') {
		if (typeof o.name !== 'string' || typeof o.by !== 'string' || !/^\d{1,20}$/.test(o.by))
			return 'bad';
		if (!Number.isSafeInteger(o.at) || (o.at as number) < 1) return 'bad';
		const r = cleanName(o.name);
		return r.ok && r.name !== null
			? { kind: 'sync', name: r.name, at: o.at as number, by: o.by }
			: 'bad';
	}
	return null;
}

// Keeps a name when it was ordered after the one held; true when it changed the record.
export function takeName(
	r: NameState,
	name: string | null,
	at: number,
	by: string | null
): boolean {
	if (at <= (r.nameAt ?? 0)) return false;
	r.name = name;
	r.nameAt = at;
	r.nameBy = by;
	return true;
}
