// The group screens, read as source like chat_screens.test.ts reads the others (the tests run
// without a DOM; a browser run drives the real screens in Chromium): a screen to
// make a group, a members screen with the admin's controls, confirms that say what stays, names
// over a group's messages, lines for who left, and a name on every control.
import { existsSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const at = (p: string): string => {
	const file = new URL(`../../${p}`, import.meta.url);
	return existsSync(file) ? readFileSync(file, 'utf8') : '';
};
const create = at('routes/(app)/chat/new/group/+page.svelte');
const members = at('routes/(app)/chat/[id]/members/+page.svelte');
const picker = at('lib/components/PeoplePicker.svelte');
const confirm = at('lib/components/ConfirmDialog.svelte');
const badge = at('lib/components/GroupBadge.svelte');
const list = at('routes/(app)/chat/Inbox.svelte');
const thread = at('routes/(app)/chat/[id]/Thread.svelte');
const newDirect = at('routes/(app)/chat/new/+page.svelte');

describe('making a group', () => {
	it('has its own screen, reached from the list and from New message', () => {
		expect(create).not.toBe('');
		expect(list).toMatch(/href="\/chat\/new\/group"/);
		expect(newDirect).toMatch(/\/chat\/new\/group/);
	});

	it('needs two people and starts the group through the chat library, never a second path', () => {
		expect(create).toMatch(/picked\.length < 2/);
		expect(create).toMatch(/openChat\(userId\)\.start\(/);
		expect(create).toMatch(/ActionGuard/);
		expect(create).toMatch(/GROUP\.needTwo/);
	});

	it('says the rule for people under 18 and the 64 limit before anything is refused', () => {
		expect(create).toMatch(/GROUP\.minorRule/);
		expect(create).toMatch(/GROUP\.createHelp/);
	});

	it('words each refusal with the group sentence, and holds back a contact whose key changed', () => {
		expect(create).toMatch(/groupFailure\(/);
		expect(create).toMatch(/contactChanges\(\)/);
		expect(create).toMatch(/CONTACT_CONFIRM/);
	});
});

describe('the people picker', () => {
	it('searches by username with the same search the search page uses', () => {
		expect(picker).toMatch(/UserSearch/);
		expect(picker).toMatch(/searchUsers/);
		expect(picker).toMatch(/<label for=/);
	});

	it('does not submit the form on Enter, and keeps every control at 44 px', () => {
		expect(picker).toMatch(/event\.key === 'Enter'/);
		expect(picker).toMatch(/min-block-size: var\(--touch\)/);
	});

	it('names each control for a screen reader with the person it acts on', () => {
		expect(picker).toMatch(/aria-label=\{`Add \$\{/);
		expect(picker).toMatch(/aria-label=\{`Take \$\{/);
		expect(picker).toMatch(/aria-pressed/);
	});

	it('puts every name in bdi and never counts past the room left', () => {
		expect(picker).toMatch(/<bdi>/);
		expect(picker).toMatch(/room/);
	});
});

describe('the members screen', () => {
	it('exists, lists who is in, who the admin is, and who is gone', () => {
		expect(members).not.toBe('');
		expect(members).toMatch(/roster\(/);
		expect(members).toMatch(/GROUP\.admin/);
		expect(members).toMatch(/GROUP\.gone/);
	});

	it('shows Remove only to the admin, and only against another person', () => {
		expect(members).toMatch(/\{#if iAmAdmin && !p\.me/);
		expect(members).toMatch(/removeMember\(/);
		expect(members).toMatch(/aria-label=\{`Remove \$\{p\.name\} from the group`\}/);
	});

	it('asks once before a removal and before leaving, with what stays', () => {
		expect(members).toMatch(/GROUP\.removeAsk\(/);
		expect(members).toMatch(/GROUP\.leaveAsk\(/);
		expect(members).toMatch(/nextAdmin\(/);
		expect(members).toMatch(/openChat\(userId\)\.leave\(/);
	});

	it('adds people later through the library, from the same picker', () => {
		expect(members).toMatch(/PeoplePicker/);
		expect(members).toMatch(/addMembers\(/);
		expect(members).toMatch(/GROUP\.addHelp/);
	});

	it('clears the find box and its results once the people are added, and only then', () => {
		// The picker is made again after an add, which empties its box and its results; a failed add
		// keeps what the person typed.
		expect(members).toMatch(/\{#key addRound\}[\s\S]*<PeoplePicker[\s\S]*\{\/key\}/);
		expect(members).toMatch(/picked = \[\];\s*addRound \+= 1;/);
	});

	it('heads the people it is about to add "People to add", not "People in this group"', () => {
		expect(members).toMatch(/heading=\{GROUP\.toAdd\}/);
		expect(picker).toMatch(/heading/);
	});

	it('gives a security code for each member, not one for the whole group', () => {
		expect(members).toMatch(/securityCode\(id, p\.id\)/);
		expect(members).toMatch(/aria-label=\{`Security code with \$\{p\.name\}`\}/);
	});

	it('keeps the list of up to 64 members in the page with rows of one height', () => {
		expect(members).toMatch(/min-block-size: 4rem/);
		expect(members).not.toMatch(/overflow-y: (auto|scroll)/);
	});

	it('guards every tap, wraps every name in bdi and draws no raw HTML', () => {
		expect(members).toMatch(/ActionGuard/);
		expect(members).toMatch(/<bdi>/);
		expect(members).not.toMatch(/\{@html|innerHTML/);
	});
});

describe('the confirm dialog', () => {
	it('is a modal dialog with a named title, a Cancel that comes first, and focus given back', () => {
		expect(confirm).toMatch(/<dialog/);
		expect(confirm).toMatch(/showModal\(\)/);
		expect(confirm).toMatch(/aria-labelledby/);
		expect(confirm.indexOf('cancel')).toBeLessThan(confirm.indexOf('onconfirm'));
		expect(confirm).toMatch(/\.focus\(\)/);
		expect(confirm).toMatch(/min-block-size: var\(--touch\)/);
	});
});

describe('the list and the thread of a group', () => {
	it('names the buttons of a request after the chat, and calls a group request an invitation', () => {
		expect(list).toMatch(/aria-label=\{`Accept \$\{/);
		expect(list).toMatch(/aria-label=\{`Decline \$\{/);
		expect(list).toMatch(/GROUP\.invitation/);
	});

	it('draws a badge with initials for a group and a letter for a person', () => {
		expect(badge).toMatch(/initials\(/);
		expect(badge).toMatch(/aria-hidden="true"/);
		expect(list).toMatch(/GroupBadge/);
		expect(thread).toMatch(/GroupBadge/);
	});

	it('shows who sent each message of a group, and who left or was removed', () => {
		expect(thread).toMatch(/senderName\(/);
		expect(thread).toMatch(/goneEntries\(/);
	});

	it('links a group to its members, and offers the security code of a direct chat only', () => {
		expect(thread).toMatch(/\/members/);
		expect(thread).toMatch(/\{#if direct && rec\?\.groupId/);
	});

	it('calls a group with no one else in it by its own words, not by an empty name', () => {
		// One helper titles both screens (hidden_partner.ts).
		expect(at('lib/chat/hidden_partner.ts')).toMatch(/GROUP\.alone/);
		expect(list).toMatch(/listTitle\(/);
		expect(thread).toMatch(/threadTitle\(/);
	});

	it('says an invitation to a group in its own words', () => {
		expect(thread).toMatch(/GROUP\.invited/);
	});
});
