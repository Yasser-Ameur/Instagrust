// Test stand ins for several tabs of one browser on one chat store: a Web Locks stub, a store whose
// writes a test can stop and watch, and a second `Chat` over the same records.
import { vi } from 'vitest';
import { Chat } from './conversations.ts';
import { ALICE, type World } from './chat-world.ts';
import type { ChatStore } from './store.ts';

// A first come first served `navigator.locks.request`, as a browser holds it for every tab of one
// origin. Call `vi.unstubAllGlobals()` after the test.
export function stubLocks(): { held: string[]; waiting: () => number } {
	const tails = new Map<string, Promise<void>>();
	let queued = 0;
	const seen = { held: [] as string[], waiting: () => queued };
	const request = async <T>(
		name: string,
		a: { signal?: AbortSignal } | ((lock: { name: string }) => Promise<T>),
		b?: (lock: { name: string }) => Promise<T>
	) => {
		const options = typeof a === 'function' ? {} : a;
		const run = typeof a === 'function' ? a : b!;
		const before = tails.get(name) ?? Promise.resolve();
		let release: (() => void) | undefined;
		tails.set(
			name,
			before.then(() => new Promise<void>((r) => (release = r)))
		);
		queued += 1;
		// A request that is aborted while it waits gives its place on at once, as a browser does.
		const aborted = new Promise<never>((_, reject) => {
			const stop = () => reject(new DOMException('aborted', 'AbortError'));
			if (options.signal?.aborted) stop();
			options.signal?.addEventListener('abort', stop, { once: true });
		});
		try {
			await Promise.race([before, aborted]);
		} catch (e) {
			queued -= 1;
			void before.then(() => release?.());
			throw e;
		}
		queued -= 1;
		seen.held.push(name);
		try {
			return await run({ name });
		} finally {
			release?.();
		}
	};
	vi.stubGlobal('navigator', Object.create(null, { locks: { value: { request } } }));
	return seen;
}

// A browser without Web Locks.
export function noLocks(): void {
	vi.stubGlobal('navigator', Object.create(null));
}

// The same records seen through one tab: `onWrite` runs before each write of the tab and may wait
// or throw; reads of a named record can be held back by `onRead`.
export function tabStore(
	base: ChatStore,
	hooks: {
		onWrite?: (name: string) => Promise<void> | void;
		onRead?: (name: string) => Promise<void> | void;
		putIfFails?: (name: string) => boolean;
	}
): ChatStore {
	return {
		...base,
		put: async (name, bytes) => {
			await hooks.onWrite?.(name);
			return base.put(name, bytes);
		},
		putIf: async (name, bytes, version) => {
			await hooks.onWrite?.(name);
			if (hooks.putIfFails?.(name)) return false;
			return base.putIf(name, bytes, version);
		},
		read: async (name) => {
			await hooks.onRead?.(name);
			return base.read(name);
		},
		get: async (name) => {
			await hooks.onRead?.(name);
			return base.get(name);
		}
	};
}

// A tab over the world's store, opened as a page that loads while the others are open.
export function openTab(w: World, store: ChatStore = w.store): Promise<Chat> {
	return Chat.open({
		userId: ALICE,
		store,
		module: w.module,
		now: () => w.clock.t,
		sleep: async () => {},
		retryMs: []
	});
}

// Lets everything that can run without a lock held by another tab run.
export async function settleTabs(): Promise<void> {
	for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 0));
}
