// A direct conversation whose partner the server hides (the partner asked to be deleted, PRD R49,
// or is purged) holds only the reader in its member list. The list and the thread header must say
// the same neutral thing for it: the list used to title it "Conversation" while the header still
// showed the partner's username from the local cache.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { HIDDEN_PARTNER, listTitle, threadTitle } from './hidden_partner';

const page = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

describe('the title of a conversation whose partner is hidden', () => {
	it('is one sentence in the list and in the thread header', () => {
		const item = { name: '', isDirect: true, closed: null };
		const header = threadTitle({ others: [], direct: true, closed: null, peerName: 'dan' });
		expect(listTitle(item)).toBe(HIDDEN_PARTNER);
		expect(header).toBe(HIDDEN_PARTNER);
		expect(header).not.toContain('dan');
	});
	it('keeps the partner name while the partner is visible', () => {
		expect(listTitle({ name: 'dan', isDirect: true, closed: null })).toBe('dan');
		expect(threadTitle({ others: ['dan'], direct: true, closed: null, peerName: 'dan' })).toBe(
			'dan'
		);
	});
	it('keeps the cached name of a conversation the user left or was removed from', () => {
		expect(listTitle({ name: 'dan', isDirect: true, closed: 'left' })).toBe('dan');
		expect(threadTitle({ others: [], direct: true, closed: 'left', peerName: 'dan' })).toBe('dan');
	});
	it('titles a group with no one else visible as the group line, not as a hidden account', () => {
		expect(listTitle({ name: '', isDirect: false, closed: null })).toBe('Only you in this group');
	});
	it('names a group by its first three other members and the count of the rest', () => {
		const g = (others: string[]) =>
			threadTitle({ others, direct: false, closed: null, peerName: null });
		expect(g(['a', 'b', 'c'])).toBe('a, b, c');
		expect(g(['a', 'b', 'c', 'd', 'e'])).toBe('a, b, c and 2 more');
	});
	it('does not let a group with one visible member read like a direct chat', () => {
		// The others are hidden or about to be erased: the reader sees one name, and the title still
		// says this is a group.
		expect(threadTitle({ others: ['dan'], direct: false, closed: null, peerName: null })).toBe(
			'Group with dan'
		);
		expect(listTitle({ name: 'dan', others: ['dan'], isDirect: false, closed: null })).toBe(
			'Group with dan'
		);
		// Two or more names, a direct chat and a named group keep their titles.
		expect(
			listTitle({ name: 'dan, eve', others: ['dan', 'eve'], isDirect: false, closed: null })
		).toBe('dan, eve');
		expect(listTitle({ name: 'dan', others: ['dan'], isDirect: true, closed: null })).toBe('dan');
		expect(
			listTitle({ name: 'dan', others: ['dan'], isDirect: false, closed: null, groupName: 'Trip' })
		).toBe('Trip');
	});
	it('is what both screens draw', () => {
		expect(page('../../routes/(app)/chat/Inbox.svelte')).toMatch(/<bdi>\{listTitle\(c\)\}<\/bdi>/);
		expect(page('../../routes/(app)/chat/[id]/Thread.svelte')).toMatch(/title = threadTitle\(/);
	});
});

describe('the title of a named group', () => {
	const g = (others: string[], groupName: string | null) =>
		threadTitle({ others, direct: false, closed: null, peerName: null, groupName });
	it('is the name in the list and in the thread header', () => {
		expect(listTitle({ name: 'a, b', isDirect: false, closed: null, groupName: 'Weekend' })).toBe(
			'Weekend'
		);
		expect(g(['a', 'b'], 'Weekend')).toBe('Weekend');
	});
	it('falls back to the member list with no name, whether the name is null or missing', () => {
		expect(g(['a', 'b'], null)).toBe('a, b');
		expect(listTitle({ name: 'a, b', isDirect: false, closed: null, groupName: null })).toBe(
			'a, b'
		);
	});
	it('keeps the name when the reader is alone or has left', () => {
		expect(g([], 'Weekend')).toBe('Weekend');
		expect(listTitle({ name: '', isDirect: false, closed: 'left', groupName: 'Weekend' })).toBe(
			'Weekend'
		);
	});
	it('never lets a name stand in for a direct conversation', () => {
		expect(
			threadTitle({ others: ['dan'], direct: true, closed: null, peerName: 'dan', groupName: 'X' })
		).toBe('dan');
		expect(listTitle({ name: 'dan', isDirect: true, closed: null, groupName: 'X' })).toBe('dan');
	});
});
