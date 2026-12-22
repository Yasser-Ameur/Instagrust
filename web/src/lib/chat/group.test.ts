// What a group screen says and shows, worked out from the conversation the server lists: who is in
// it, who the admin is, who goes on as admin when the admin leaves, who left or was removed, how
// many more people fit, and the words of each control and refusal (no dash, no blame).
import { describe, expect, it } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { Conversation } from '#lib/api/types.ts';
import {
	MAX_MEMBERS,
	goneEntries,
	goneLines,
	headerPeople,
	initials,
	nextAdmin,
	roster,
	room,
	senderName
} from './group.ts';
import { GROUP, WORDS } from './words.ts';
import { ChatError, groupSentence, memberSentence } from './warnings.ts';
import { threadTitle } from './hidden_partner.ts';

const brief = (id: string, name: string) => ({
	id,
	username: name.toLowerCase(),
	display_name: name,
	avatar: null,
	is_private: false
});
const view = (
	members: [string, string, Conversation['members'][number]['state']][],
	admin: string | null = '1'
): Conversation => ({
	id: '9',
	group_id: 'g',
	is_direct: false,
	admin_user_id: admin,
	members: members.map(([id, name, state]) => ({ user: brief(id, name), state })),
	my_state: 'accepted',
	epoch: 1,
	last_seq: 3,
	my_acked_seq: null,
	pending_removals: []
});
const trio = view([
	['1', 'Ana', 'accepted'],
	['2', 'Ben', 'accepted'],
	['3', 'Cy', 'requested'],
	['4', 'Di', 'left'],
	['5', 'Ed', 'removed'],
	['6', 'Flo', 'declined']
]);

describe('the roster of a group', () => {
	it('lists who is in, marks the admin and the viewer, and keeps the server order', () => {
		const r = roster(trio, '2');
		expect(r.present.map((p) => p.name)).toEqual(['Ana', 'Ben', 'Cy']);
		expect(r.present.find((p) => p.name === 'Ana')).toMatchObject({ admin: true, me: false });
		expect(r.present.find((p) => p.name === 'Ben')).toMatchObject({ admin: false, me: true });
		expect(r.present.find((p) => p.name === 'Cy')?.state).toBe('requested');
		expect(r.admin?.name).toBe('Ana');
	});

	it('never lists a person who declined, and keeps those who left or were removed apart', () => {
		const r = roster(trio, '2');
		expect(r.present.map((p) => p.name)).not.toContain('Flo');
		expect(r.gone.map((p) => p.name)).toEqual(['Di', 'Ed']);
	});

	it('falls back to the username for a member with no display name', () => {
		const v = view([['1', '', 'accepted']]);
		v.members[0].user.username = 'ana';
		expect(roster(v, '9').present[0].name).toBe('ana');
	});

	it('counts the room left under the cap of 64, requested members included', () => {
		expect(MAX_MEMBERS).toBe(64);
		expect(room(trio)).toBe(61);
		const full = view(Array.from({ length: 64 }, (_, i) => [String(i + 1), `U${i}`, 'accepted']));
		expect(room(full)).toBe(0);
	});
});

describe('who becomes admin', () => {
	it('is the member who joined first after the admin and is still in, never the leaver', () => {
		expect(nextAdmin(trio, '1')?.name).toBe('Ben');
		const v = view([
			['1', 'Ana', 'accepted'],
			['2', 'Ben', 'left'],
			['3', 'Cy', 'requested'],
			['4', 'Di', 'accepted']
		]);
		expect(nextAdmin(v, '1')?.name).toBe('Di');
	});

	it('is nobody when no one else is accepted', () => {
		const v = view([
			['1', 'Ana', 'accepted'],
			['2', 'Ben', 'requested']
		]);
		expect(nextAdmin(v, '1')).toBeNull();
	});
});

describe('the lines for members who are gone', () => {
	it('says Ana left and Ben was removed, in the server order, and nothing for a decline', () => {
		expect(goneLines(trio, '2')).toEqual(['Di left.', 'Ed was removed.']);
	});

	it('says You left for the viewer', () => {
		const v = view([
			['1', 'Ana', 'accepted'],
			['2', 'Ben', 'left']
		]);
		expect(goneLines(v, '2')).toEqual(['You left.']);
	});
});

describe('the time of the lines for members who are gone', () => {
	it('gives each line the time this device first saw the member gone, and none when unknown', () => {
		expect(goneEntries(trio, '2', { '4': 1_700_000_000_000 })).toEqual([
			{ text: 'Di left.', at: 1_700_000_000_000 },
			{ text: 'Ed was removed.', at: null }
		]);
		expect(goneEntries(trio, '2').map((e) => e.text)).toEqual(goneLines(trio, '2'));
	});
});

describe('names of senders who are gone', () => {
	it('keeps the last known name with (left) for a sender the server no longer lists', () => {
		expect(senderName(null, '3', { '3': 'Cy' })).toBe('Cy (left)');
		expect(senderName(trio, '99', { '99': 'Gus' })).toBe('Gus (left)');
		expect(senderName(trio, '99', {})).toBe(GROUP.formerMember);
	});
	it('says (left) for a member the server lists as left or removed, and nothing for a present one', () => {
		expect(senderName(trio, '4')).toBe('Di (left)');
		expect(senderName(trio, '5')).toBe('Ed (left)');
		expect(senderName(trio, '3', { '3': 'Old' })).toBe('Cy');
	});
});

describe('the header of a group thread', () => {
	it('lists the members who are in the group, not one who left or was removed', () => {
		const people = headerPeople(trio, '1');
		expect(people.map((p) => p.name)).toEqual(['Ben', 'Cy']);
		const title = threadTitle({
			others: people.map((p) => p.name),
			direct: false,
			closed: null,
			peerName: null
		});
		expect(title).toBe('Ben, Cy');
		expect(title).not.toContain('Di');
		expect(title).not.toContain('Ed');
	});

	it('keeps the other person of a direct chat as the server lists them', () => {
		const direct = { ...trio, is_direct: true } as Conversation;
		expect(headerPeople(direct, '1').map((p) => p.name)).toEqual(['Ben', 'Cy', 'Di', 'Ed', 'Flo']);
		expect(headerPeople(null, '1')).toEqual([]);
	});

	it('still names an old message of a member who left, with the name as it was', () => {
		expect(senderName(trio, '4')).toBe('Di (left)');
		expect(senderName(null, '4', { '4': 'Di' })).toBe('Di (left)');
		expect(senderName(trio, '4')).not.toContain('Someone');
	});
});

describe('a member the server hides', () => {
	// Cy asked to be deleted: the server leaves Cy out of the list, and the reader sees two.
	const hidden = view([
		['1', 'Ana', 'accepted'],
		['2', 'Ben', 'accepted']
	]);

	it('is not in the roster, not in the lines for who is gone and not counted by the screen', () => {
		const r = roster(hidden, '1');
		expect(r.present.map((p) => p.name)).toEqual(['Ana', 'Ben']);
		expect(r.gone).toEqual([]);
		expect(goneLines(hidden, '1')).toEqual([]);
	});

	it('leaves the title as the group of the people who are listed', () => {
		const others = roster(hidden, '1')
			.present.filter((p) => !p.me)
			.map((p) => p.name);
		expect(threadTitle({ others, direct: false, closed: null, peerName: null })).toBe(
			'Group with Ben'
		);
	});

	it('keeps the name that was known over the messages already shown, with (left)', () => {
		expect(senderName(hidden, '3', { '3': 'Cy' })).toBe('Cy (left)');
		expect(senderName(hidden, '3')).toBe(GROUP.formerMember);
	});

	it('can leave fewer places than the screen counts, and the server then answers 409 as full', () => {
		// The server counts a hidden member toward the 64; the screen cannot, and offers the place.
		expect(room(hidden)).toBe(MAX_MEMBERS - 2);
		expect(groupSentence(new ApiFailure('conflict', 409, 'full', null, null), {})).toBe(GROUP.full);
	});
});

describe('names in a thread', () => {
	it('names a sender from the roster, and says A former member for one the server does not list and never named', () => {
		expect(senderName(trio, '3')).toBe('Cy');
		expect(senderName(trio, '99')).toBe(GROUP.formerMember);
		expect(senderName(null, '3')).toBe(GROUP.formerMember);
	});

	it('draws initials from the first two other members, with a person for none', () => {
		expect(initials(['Ana Lee', 'ben'])).toBe('AB');
		expect(initials(['Ana'])).toBe('A');
		expect(initials([])).toBe('?');
	});
});

describe('the words of the group controls', () => {
	it('tells who stops receiving and what stays, in one sentence each', () => {
		expect(GROUP.removeAsk('Ben')).toBe(
			'Ben will stop receiving new messages. Messages already on their devices stay there.'
		);
		expect(GROUP.leaveAsk(null, false)).toBe(
			'You will stop receiving new messages from this group. Messages already on your devices stay there.'
		);
	});

	it('tells the admin who takes over, or that no one can', () => {
		expect(GROUP.leaveAsk('Ben', true)).toContain('Ben joined the group first after you');
		expect(GROUP.leaveAsk('Ben', true)).toContain('becomes the admin');
		expect(GROUP.leaveAsk(null, true)).toContain('No one else can take over as admin');
	});

	it('uses no dash as punctuation in any sentence it says', () => {
		const said = [
			...Object.values(GROUP).filter((v): v is string => typeof v === 'string'),
			GROUP.removeAsk('Ben'),
			GROUP.leaveAsk('Ben', true),
			GROUP.leaveAsk(null, true),
			GROUP.leaveAsk(null, false),
			GROUP.roomFor(1),
			GROUP.roomFor(5)
		];
		for (const s of said) expect(s).not.toMatch(/[–—]| - /);
	});

	it('says how much room is left', () => {
		expect(GROUP.roomFor(1)).toBe('There is room for 1 more person.');
		expect(GROUP.roomFor(5)).toBe('There is room for 5 more people.');
		expect(GROUP.roomFor(0)).toBe(GROUP.full);
	});
});

describe('the sentence for a refusal in a group', () => {
	const names = { '2': 'Ben' };
	it('names the person who cannot be added', () => {
		expect(groupSentence(new ChatError('denied', ['2']), names)).toContain('Ben cannot be added');
	});

	it('explains the rule for people under 18 on the 403 of the server, without naming anyone', () => {
		const s = groupSentence(new ApiFailure('forbidden', 403, 'x', null, null), names);
		expect(s).toContain('under 18');
		expect(s).toContain('follow');
	});

	it('says the group is full on a 409', () => {
		expect(groupSentence(new ApiFailure('conflict', 409, 'x', null, null), names)).toBe(GROUP.full);
	});

	it('names the person with no device', () => {
		expect(groupSentence(new ChatError('no_devices', ['2']), names)).toBe(
			'Ben has no device that can receive chats yet.'
		);
	});

	it('leaves every other failure to the words every chat screen shares', () => {
		expect(groupSentence(new ChatError('own_key'), names)).toContain('Your own chat key');
	});
});

describe('the sentence for a failed removal or leave', () => {
	it('says only the admin removes people, on the 403 of the server', () => {
		expect(memberSentence(new ApiFailure('forbidden', 403, 'x', null, null))).toBe(GROUP.onlyAdmin);
	});

	it('says the person is no longer in the group on a 404', () => {
		expect(memberSentence(new ApiFailure('not_found', 404, 'x', null, null))).toBe(
			GROUP.notInGroup
		);
	});

	it('leaves every other failure to the words every chat screen shares', () => {
		expect(memberSentence(new ApiFailure('internal', 503, 'x', null, null))).toBe(
			WORDS.unavailable
		);
	});
});
