// The notifications in three groups by day: Today, This week, Earlier; empty groups are left out and
// the order inside a group is the order given.
import { describe, expect, it } from 'vitest';
import { foldLikes, groupLabel, groupNotifications } from './notification_groups.ts';
import type { Notification } from '#lib/api/types.ts';

const NOW = new Date(2026, 11, 20, 15, 0, 0).getTime();
const at = (daysAgo: number, hour = 12) =>
	new Date(2026, 11, 20 - daysAgo, hour, 0, 0).toISOString();
const n = (id: string, created_at: string) => ({ id, created_at }) as Notification;

describe('groupLabel', () => {
	it('puts the same calendar day in Today, even early in the morning', () => {
		expect(groupLabel(at(0, 0), NOW)).toBe('Today');
		expect(groupLabel(at(0, 14), NOW)).toBe('Today');
	});
	it('puts the six days before in This week and older in Earlier', () => {
		expect(groupLabel(at(1, 23), NOW)).toBe('This week');
		expect(groupLabel(at(6, 1), NOW)).toBe('This week');
		expect(groupLabel(at(7, 12), NOW)).toBe('Earlier');
		expect(groupLabel(at(90), NOW)).toBe('Earlier');
	});
	it('sends a time that does not parse to Earlier', () => {
		expect(groupLabel('not a time', NOW)).toBe('Earlier');
	});
});

describe('groupNotifications', () => {
	it('groups in order and keeps the order inside each group', () => {
		const groups = groupNotifications(
			[n('a', at(0)), n('b', at(0, 9)), n('c', at(3)), n('d', at(30))],
			NOW
		);
		expect(groups.map((g) => g.label)).toEqual(['Today', 'This week', 'Earlier']);
		expect(groups[0].items.map((i) => i.id)).toEqual(['a', 'b']);
		expect(groups[2].items.map((i) => i.id)).toEqual(['d']);
	});
	it('leaves out a group with nothing in it', () => {
		expect(groupNotifications([n('a', at(40))], NOW).map((g) => g.label)).toEqual(['Earlier']);
		expect(groupNotifications([], NOW)).toEqual([]);
	});
});

describe('foldLikes', () => {
	const like = (id: string, post: string, user: string) =>
		({
			id,
			kind: 'like',
			post_id: post,
			actor: { id: user, username: user },
			created_at: ''
		}) as unknown as Notification;
	it('folds the likes of one post into the first of them', () => {
		const rows = foldLikes([
			like('1', 'p', 'a'),
			like('2', 'q', 'b'),
			like('3', 'p', 'c'),
			like('4', 'p', 'd')
		]);
		expect(rows.map((r) => r.lead.id)).toEqual(['1', '2']);
		expect(rows[0].others.map((o) => o.id)).toEqual(['3', '4']);
	});
	it('leaves other kinds alone', () => {
		const follow = {
			id: '9',
			kind: 'follow',
			post_id: null,
			actor: { id: 'z' }
		} as unknown as Notification;
		expect(foldLikes([follow, follow]).length).toBe(2);
	});
});
