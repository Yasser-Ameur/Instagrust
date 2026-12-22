// The notifications list in three groups, as the page shows it: "Today" (the same calendar day as
// now), "This week" (the six days before) and "Earlier". The order of the items is kept, newest
// first as the server sends them; a group with no item is left out. A time that does not parse goes
// to "Earlier", so a bad value never hides a notification.

import type { Notification } from '#lib/api/types.ts';

export type Group = { label: 'Today' | 'This week' | 'Earlier'; items: Notification[] };

const DAY = 24 * 60 * 60 * 1000;

function startOfDay(ms: number): number {
	const d = new Date(ms);
	d.setHours(0, 0, 0, 0);
	return d.getTime();
}

export function groupLabel(at: string, now: number): Group['label'] {
	const t = Date.parse(at);
	if (!Number.isFinite(t)) return 'Earlier';
	const today = startOfDay(now);
	if (t >= today) return 'Today';
	if (t >= today - 6 * DAY) return 'This week';
	return 'Earlier';
}

export function groupNotifications(items: Notification[], now: number): Group[] {
	const groups: Group[] = [
		{ label: 'Today', items: [] },
		{ label: 'This week', items: [] },
		{ label: 'Earlier', items: [] }
	];
	for (const n of items) {
		const label = groupLabel(n.created_at, now);
		groups.find((g) => g.label === label)?.items.push(n);
	}
	return groups.filter((g) => g.items.length > 0);
}

// A row of the page: a notification and, for likes of one post, the others folded into it. The
// first like of a post in a group leads, in the place it had; the rest of that post's likes by
// other people join it, so "a, b and 3 others liked your post" is one row.
export type Row = { lead: Notification; others: Notification[] };

export function foldLikes(items: Notification[]): Row[] {
	const rows: Row[] = [];
	const byPost = new Map<string, Row>();
	for (const n of items) {
		const post = n.kind === 'like' && n.actor && n.post_id ? String(n.post_id) : null;
		const known = post ? byPost.get(post) : undefined;
		if (known && known.lead.actor?.id !== n.actor?.id) {
			known.others.push(n);
			continue;
		}
		const row: Row = { lead: n, others: [] };
		rows.push(row);
		if (post && !known) byPost.set(post, row);
	}
	return rows;
}
