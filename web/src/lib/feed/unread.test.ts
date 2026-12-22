// The bell's dot: unread follows the first page of notifications, never marks anything read, stays
// off on the notifications page and keeps its last value when a read fails.
import { beforeEach, describe, expect, it } from 'vitest';
import {
	countChatUnread,
	forgetUnread,
	setChatUnread,
	unread,
	watchChatUnread,
	watchUnread,
	type ChatUnreadDeps,
	type UnreadDeps
} from './unread.svelte.ts';
import type { Conversation, Notification } from '#lib/api/types.ts';

const item = (read: boolean) => ({ read }) as Notification;
const flush = () => new Promise((r) => setTimeout(r, 0));

function deps(over: Partial<UnreadDeps> = {}) {
	const ticks: (() => void)[] = [];
	const focus: (() => void)[] = [];
	const d: UnreadDeps = {
		read: () => Promise.resolve({ items: [item(true), item(false)], next_cursor: null }),
		visible: () => true,
		every: (fn) => (ticks.push(fn), () => {}),
		onFocus: (fn) => (focus.push(fn), () => {}),
		reading: () => false,
		...over
	};
	return { d, ticks, focus };
}

beforeEach(() => forgetUnread());

describe('the unread dot', () => {
	it('is on when an item of the first page is unread, and off when all are read', async () => {
		let items = [item(true), item(false)];
		const { d, ticks } = deps({ read: () => Promise.resolve({ items, next_cursor: null }) });
		watchUnread(() => false, d);
		await flush();
		expect(unread.notifications).toBe(true);
		items = [item(true)];
		ticks[0]();
		await flush();
		expect(unread.notifications).toBe(false);
	});

	it('stays off while the notifications page is open', async () => {
		const { d } = deps({ reading: () => true });
		unread.notifications = true;
		watchUnread(() => true, d);
		await flush();
		expect(unread.notifications).toBe(false);
	});

	it('keeps its value when a read fails, and does not read a hidden page', async () => {
		const { d, focus } = deps({ read: () => Promise.reject(new Error('down')) });
		unread.notifications = true;
		watchUnread(() => false, d);
		await flush();
		expect(unread.notifications).toBe(true);
		let reads = 0;
		const hidden = deps({
			visible: () => false,
			read: () => (reads++, Promise.resolve({ items: [], next_cursor: null }))
		});
		watchUnread(() => false, hidden.d);
		hidden.focus[0]();
		await flush();
		expect(reads).toBe(0);
		expect(focus).toHaveLength(1);
	});
});

describe('the chat count', () => {
	it('takes a whole count of zero or more and forgets it with the session', () => {
		setChatUnread(3.9);
		expect(unread.chat).toBe(3);
		setChatUnread(-2);
		expect(unread.chat).toBe(0);
		setChatUnread(Number.NaN);
		expect(unread.chat).toBe(0);
		setChatUnread(5);
		forgetUnread();
		expect(unread.chat).toBe(0);
	});
});

describe('the chat count', () => {
	const conv = (
		my_state: 'requested' | 'accepted',
		last_seq: number,
		my_acked_seq: number | null
	) => ({ my_state, last_seq, my_acked_seq }) as Conversation;

	it('counts requests and accepted chats past what the viewer acknowledged', () => {
		expect(
			countChatUnread([
				conv('accepted', 5, 5),
				conv('accepted', 6, 5),
				conv('accepted', 2, null),
				conv('requested', 0, null),
				conv('accepted', 0, null)
			])
		).toBe(3);
	});

	it('is set from the list while no chat screen is open, and left alone while one is', async () => {
		let open = false;
		const { d, ticks } = chatDeps({
			read: () => Promise.resolve({ items: [conv('accepted', 4, 1)], next_cursor: null }),
			reading: () => open
		});
		watchChatUnread(() => open, d);
		await flush();
		expect(unread.chat).toBe(1);
		setChatUnread(7);
		open = true;
		ticks[0]();
		await flush();
		expect(unread.chat).toBe(7);
	});

	it('keeps the last count when a read fails', async () => {
		setChatUnread(2);
		const { d } = chatDeps({ read: () => Promise.reject(new Error('down')) });
		watchChatUnread(() => false, d);
		await flush();
		expect(unread.chat).toBe(2);
	});

	it('does not read while the page is hidden', async () => {
		let reads = 0;
		const { d } = chatDeps({
			visible: () => false,
			read: () => (reads++, Promise.resolve({ items: [], next_cursor: null }))
		});
		watchChatUnread(() => false, d);
		await flush();
		expect(reads).toBe(0);
	});
});

function chatDeps(over: Partial<ChatUnreadDeps> = {}) {
	const ticks: (() => void)[] = [];
	const d: ChatUnreadDeps = {
		read: () => Promise.resolve({ items: [], next_cursor: null }),
		visible: () => true,
		every: (fn) => (ticks.push(fn), () => {}),
		onFocus: () => () => {},
		reading: () => false,
		...over
	};
	return { d, ticks };
}
