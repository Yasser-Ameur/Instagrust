// The title of a direct conversation whose partner the server hides: a user who asked to be
// deleted is left out of the member list (PRD R49), and a purged one is gone. The client cannot
// tell the two apart, so one neutral sentence serves both and the header never shows a name the
// server no longer lets the reader see.
import type { ConvRecord } from './conversations';
import { GROUP } from './words';

export const HIDDEN_PARTNER = 'Account unavailable';

export function listTitle(c: {
	name: string;
	isDirect: boolean;
	closed: ConvRecord['closed'];
	// The name the members gave a group, which only they can read (DESIGN 4.10.11).
	groupName?: string | null;
	// The members the reader sees, other than the reader.
	others?: string[];
}): string {
	if (!c.isDirect && c.groupName) return c.groupName;
	if (!c.isDirect && c.others?.length === 1) return withOne(c.others[0]);
	if (c.name) return c.name;
	if (!c.isDirect) return GROUP.alone;
	return c.closed ? 'Conversation' : HIDDEN_PARTNER;
}

// A group in which the reader sees one other person (the rest are hidden, or it holds two) must
// not read like a direct chat, whose title is the bare name.
const withOne = (name: string): string => `Group with ${name}`;

// A group is called by its name when it has one, else by its first three other members, then by how many more there are.
export function threadTitle(t: {
	others: string[];
	direct: boolean;
	closed: ConvRecord['closed'];
	peerName: string | null;
	groupName?: string | null;
}): string {
	if (!t.direct && t.groupName) return t.groupName;
	if (t.direct) {
		if (t.others.length) return t.others.join(', ');
		return t.closed ? (t.peerName ?? '') : HIDDEN_PARTNER;
	}
	if (t.others.length === 0) return GROUP.alone;
	if (t.others.length === 1) return withOne(t.others[0]);
	const more = t.others.length - 3;
	return t.others.slice(0, 3).join(', ') + (more > 0 ? ` and ${more} more` : '');
}
