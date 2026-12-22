// Whether something is unread in the notifications, for the dot on the shell's bell. The first
// page of GET /notifications is read once a minute while the page is visible, and again when the
// window gets focus, without marking anything read: the notifications page does that. While that
// page is open the dot is off. A failed read leaves the dot as it was.

import { api } from '#lib/api/client.ts';
import type { Conversation, Notification, Page } from '#lib/api/types.ts';

// `chat` is the number of conversations with something new: the chat inbox reports its own count
// with setChatUnread, and watchChatUnread reads the server's list while no chat screen is open. The
// shell only shows it on the Chat tab.
export const unread = $state({ notifications: false, chat: 0 });

export function setChatUnread(count: number): void {
	unread.chat = Number.isFinite(count) ? Math.max(0, Math.floor(count)) : 0;
}

export const UNREAD_EVERY_MS = 60_000;

export type UnreadDeps = {
	read: (signal: AbortSignal) => Promise<Page<Notification>>;
	visible: () => boolean;
	every: (fn: () => void, ms: number) => () => void;
	onFocus: (fn: () => void) => () => void;
	// True while the notifications page is open.
	reading: () => boolean;
};

const realDeps = (reading: () => boolean): UnreadDeps => ({
	read: (signal) => api<Page<Notification>>('GET', '/notifications', undefined, { signal }),
	visible: () => document.visibilityState === 'visible',
	every: (fn, ms) => {
		const id = setInterval(fn, ms);
		return () => clearInterval(id);
	},
	onFocus: (fn) => {
		window.addEventListener('focus', fn);
		return () => window.removeEventListener('focus', fn);
	},
	reading
});

// Starts the watch and returns the function that ends it.
export function watchUnread(
	reading: () => boolean,
	deps: UnreadDeps = realDeps(reading)
): () => void {
	let controller: AbortController | null = null;
	let ended = false;
	const poll = async (): Promise<void> => {
		if (ended) return;
		if (deps.reading()) {
			unread.notifications = false;
			return;
		}
		if (!deps.visible() || controller) return;
		const c = (controller = new AbortController());
		try {
			const page = await deps.read(c.signal);
			if (!ended && !deps.reading() && Array.isArray(page?.items)) {
				unread.notifications = page.items.some((n) => n.read === false);
			}
		} catch {
			// The dot stays as it was.
		} finally {
			controller = null;
		}
	};
	void poll();
	const stopEvery = deps.every(() => void poll(), UNREAD_EVERY_MS);
	const stopFocus = deps.onFocus(() => void poll());
	return () => {
		ended = true;
		controller?.abort();
		stopEvery();
		stopFocus();
	};
}

// Forgets what was known, as when the viewer signs out.
export function forgetUnread(): void {
	unread.notifications = false;
	unread.chat = 0;
}

// How many conversations need the viewer, from the list the server keeps (GET /conversations): an
// accepted one whose last message is past what the viewer acknowledged, and every request. This is
// all the server knows without opening the chat: it cannot tell the viewer's own last message,
// which the chat inbox can, so the inbox's own count replaces this one while it is open.
export function countChatUnread(items: Conversation[]): number {
	let n = 0;
	for (const c of items) {
		if (c.my_state === 'requested') n++;
		else if (c.last_seq > (c.my_acked_seq ?? 0)) n++;
	}
	return n;
}

export type ChatUnreadDeps = {
	read: (signal: AbortSignal) => Promise<Page<Conversation>>;
	visible: () => boolean;
	every: (fn: () => void, ms: number) => () => void;
	onFocus: (fn: () => void) => () => void;
	// True while a chat screen is open: it reports the count itself.
	reading: () => boolean;
};

const realChatDeps = (reading: () => boolean): ChatUnreadDeps => ({
	read: (signal) =>
		api<Page<Conversation>>('GET', '/conversations?limit=50', undefined, { signal }),
	visible: () => document.visibilityState === 'visible',
	every: (fn, ms) => {
		const id = setInterval(fn, ms);
		return () => clearInterval(id);
	},
	onFocus: (fn) => {
		window.addEventListener('focus', fn);
		return () => window.removeEventListener('focus', fn);
	},
	reading
});

// Starts the chat count watch and returns the function that ends it. A failed read, or a server
// without chat, leaves the count as it was.
export function watchChatUnread(
	reading: () => boolean,
	deps: ChatUnreadDeps = realChatDeps(reading)
): () => void {
	let controller: AbortController | null = null;
	let ended = false;
	const poll = async (): Promise<void> => {
		if (ended || deps.reading() || !deps.visible() || controller) return;
		const c = (controller = new AbortController());
		try {
			const page = await deps.read(c.signal);
			if (!ended && !deps.reading() && Array.isArray(page?.items)) {
				setChatUnread(countChatUnread(page.items));
			}
		} catch {
			// The count stays as it was.
		} finally {
			controller = null;
		}
	};
	void poll();
	const stopEvery = deps.every(() => void poll(), UNREAD_EVERY_MS);
	const stopFocus = deps.onFocus(() => void poll());
	return () => {
		ended = true;
		controller?.abort();
		stopEvery();
		stopFocus();
	};
}
