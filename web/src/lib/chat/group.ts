// What a group screen shows, worked out from the conversation the server lists (DESIGN 4.4.2
// Conversation): the members in the order the server gives them (the order they joined), the
// admin, who goes on as admin if the admin leaves (the member who joined first and is still in,
// DESIGN 4.10.6), and who is gone. Nothing here reads the MLS state or the network.
import type { Conversation } from '#lib/api/types.ts';
import { GROUP } from '#lib/chat/words.ts';

// A group holds 64 people, the creator included (PRD R30).
export const MAX_MEMBERS = 64;

export type Person = {
	id: string;
	name: string;
	state: Conversation['members'][number]['state'];
	admin: boolean;
	me: boolean;
};

const nameOf = (m: Conversation['members'][number]): string =>
	m.user.display_name.trim() || m.user.username;

const live = (state: Person['state']): boolean => state === 'accepted' || state === 'requested';

export function roster(
	view: Conversation,
	me: string
): { present: Person[]; gone: Person[]; admin: Person | null } {
	const all: Person[] = view.members.map((m) => ({
		id: m.user.id,
		name: nameOf(m),
		state: m.state,
		admin: m.user.id === view.admin_user_id,
		me: m.user.id === me
	}));
	const present = all.filter((p) => live(p.state));
	return {
		present,
		// Someone who declined was never told to anyone as gone: nothing is said of them.
		gone: all.filter((p) => p.state === 'left' || p.state === 'removed'),
		admin: present.find((p) => p.admin) ?? null
	};
}

// The people the header and the badge of a thread name: for a group, the other members who are in
// it now (a member who left or was removed has a line of their own below the messages); for a
// direct chat, the other person as the server lists them.
export function headerPeople(
	view: Conversation | null,
	me: string
): { id: string; name: string }[] {
	if (!view) return [];
	if (!view.is_direct)
		return roster(view, me)
			.present.filter((p) => !p.me)
			.map((p) => ({ id: p.id, name: p.name }));
	return view.members
		.filter((m) => m.user.id !== me)
		.map((m) => ({ id: m.user.id, name: m.user.display_name || m.user.username }));
}

// The person the server makes admin when `leaving` leaves: the earliest member still accepted.
export function nextAdmin(view: Conversation, leaving: string): Person | null {
	return (
		roster(view, leaving).present.find((p) => p.state === 'accepted' && p.id !== leaving) ?? null
	);
}

// "Ana left." and "Ben was removed.", in the order the server lists them. The server says who is
// gone and not when, so each line carries the time this device first saw the person gone (the
// record keeps it), or none when it never did.
export function goneEntries(
	view: Conversation,
	me: string,
	goneAt: Record<string, number> = {}
): { text: string; at: number | null }[] {
	return roster(view, me).gone.map((p) => ({
		text:
			p.state === 'left'
				? `${p.me ? 'You' : p.name} left.`
				: `${p.me ? 'You' : p.name} was removed.`,
		at: goneAt[p.id] ?? null
	}));
}

export function goneLines(view: Conversation, me: string): string[] {
	return goneEntries(view, me).map((e) => e.text);
}

// How many more people fit.
export function room(view: Conversation): number {
	return Math.max(0, MAX_MEMBERS - view.members.filter((m) => live(m.state)).length);
}

// The name over a message. A member who left or was removed keeps the name with "(left)". A
// sender the server does not list (an account that is being deleted is left out of the list, and
// so is every member of a group this device is out of) keeps the last name this device knew, also
// with "(left)", and is "A former member" when it never knew one: a sender who is neither listed
// nor remembered is no longer in the group. No name is ever looked up for them.
export function senderName(
	view: Conversation | null,
	userId: string | null,
	known: Record<string, string> = {}
): string {
	const m = view?.members.find((x) => x.user.id === userId);
	if (m) return m.state === 'left' || m.state === 'removed' ? `${nameOf(m)} (left)` : nameOf(m);
	const last = userId === null ? undefined : known[userId];
	return last ? `${last} (left)` : GROUP.formerMember;
}

// The letters in the round badge of a group: the first character of the first two names. It takes
// a code point, not a grapheme (components/grapheme.ts), so that the chat screens do not pull that
// module into a chunk of their own and cost every screen with an avatar one more file to load.
export function initials(names: string[]): string {
	const letters = names
		.slice(0, 2)
		.map((n) => (Array.from(n.trim())[0] ?? '').toLocaleUpperCase())
		.join('');
	return letters || '?';
}

// A person chosen for a group on the screen that makes one or adds to one.
export type Picked = { id: string; name: string };
