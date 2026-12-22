// Message on a profile opens the conversation the viewer already has with that person.
import { readFileSync } from 'node:fs';
import { describe, expect, it, vi } from 'vitest';
import type { Conversation } from '#lib/api/types.ts';

let pages: { items: Conversation[]; next_cursor: string | null }[] = [];
let fail = false;
const sent: string[] = [];

vi.mock('#lib/api/client.ts', async (actual) => ({
	...(await actual<typeof import('#lib/api/client.ts')>()),
	api: async (method: string, path: string) => {
		sent.push(`${method} ${path}`);
		if (fail) throw new Error('down');
		return pages[sent.length - 1] ?? { items: [], next_cursor: null };
	}
}));

const { directChatWith } = await import('./direct_chat.ts');

const member = (id: string, state: 'accepted' | 'requested' | 'left' = 'accepted') => ({
	user: { id, username: `u${id}`, display_name: `U ${id}`, avatar: null, is_private: false },
	state
});
const conv = (id: string, direct: boolean, others: ReturnType<typeof member>[]): Conversation => ({
	id,
	group_id: 'g',
	is_direct: direct,
	admin_user_id: null,
	members: [member('1'), ...others],
	my_state: 'accepted',
	epoch: 0,
	last_seq: 0,
	my_acked_seq: null,
	pending_removals: []
});

describe('the direct conversation with a person', () => {
	it('is the direct one listing that person, on any page', async () => {
		sent.length = 0;
		fail = false;
		pages = [
			{ items: [conv('10', false, [member('2'), member('3')])], next_cursor: 'c1' },
			{
				items: [conv('11', true, [member('3')]), conv('12', true, [member('2')])],
				next_cursor: null
			}
		];
		expect(await directChatWith('2')).toBe('12');
		expect(sent).toEqual(['GET /conversations?limit=50', 'GET /conversations?limit=50&cursor=c1']);
	});

	it('is none when there is no direct conversation with them, or they left it', async () => {
		sent.length = 0;
		pages = [
			{
				items: [conv('10', false, [member('2')]), conv('11', true, [member('2', 'left')])],
				next_cursor: null
			}
		];
		expect(await directChatWith('2')).toBeNull();
	});

	it('is none when the server cannot say, so Message keeps leading to the compose page', async () => {
		sent.length = 0;
		fail = true;
		expect(await directChatWith('2')).toBeNull();
	});
});

describe('the Message button on a profile', () => {
	const page = readFileSync(
		new URL('../../routes/(app)/u/[username]/+page.svelte', import.meta.url),
		'utf8'
	);
	it('opens the existing conversation, else the compose page', () => {
		expect(page).toMatch(/resolve\('\/\(app\)\/chat\/\[id\]', \{ id: chatId \}\)/);
		expect(page).toContain('`/chat/new?to=${encodeURIComponent(profile.user.username)}`');
	});
});
