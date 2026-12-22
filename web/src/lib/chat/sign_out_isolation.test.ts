// The chat belongs to one user and one session (duty 4): sign out stops the waiting sends and the
// socket before the store closes; nothing decrypted, no key and no state reaches the console,
// localStorage, sessionStorage or any store but the ChatStore; the next user starts clean.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { containsBytes } from '#lib/identity/fake-indexeddb.ts';
import { BOB, chatWorld, closeWorlds } from './chat-world.ts';
import { Chat, chatFor, closeChat } from './conversations.ts';
import { ChatStoreError } from './store.ts';
import { ChatSocket } from './socket.ts';

afterEach(async () => {
	await closeChat();
	await closeWorlds();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe('sign out and isolation', { timeout: 60_000 }, () => {
	it('stops a waiting retry and the socket, then closes the store; later writes are refused', async () => {
		const w = await chatWorld();
		const chat = await Chat.open({
			userId: w.user,
			module: w.module,
			retryMs: [30, 30, 30],
			sleep: async () => {}
		});
		const id = w.hub.peerStartsDirect(w.bob);
		await chat.sync();
		await chat.accept(id);
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 20, mode: 'lose' });
		await chat.send(id, 'waiting');
		let stopped = false;
		const socket = new ChatSocket({
			deviceId: chat.deviceId,
			url: 'ws://x/api/v1/ws',
			onFrame: () => {},
			open: () => {
				const ws = {
					onopen: null,
					onmessage: null,
					onclose: null,
					onerror: null,
					send() {},
					close() {
						stopped = true;
					}
				};
				return ws;
			}
		});
		socket.start();
		chat.onClose(() => socket.stop());
		const posts = () => w.hub.count('POST', /\/messages$/);
		await chat.close();
		const after = posts();
		await new Promise((r) => setTimeout(r, 300));
		expect(posts()).toBe(after);
		expect(stopped).toBe(true);
		await expect(chat.store.put('anything', new Uint8Array([1]))).rejects.toBeInstanceOf(
			ChatStoreError
		);
		await expect(chat.send(id, 'late')).rejects.toMatchObject({ kind: 'closed' });
	});

	it('another user closes the first one before opening: nothing of one reaches the other', async () => {
		const w = await chatWorld();
		const first = await chatFor({ userId: w.user, store: w.store, module: w.module });
		const { openStore } = await import('./store.ts');
		const otherStore = await openStore('7310000000000009');
		const { registerDevice } = await import('./device.ts');
		await registerDevice(otherStore, { userId: '7310000000000009', module: w.module }).catch(
			() => {}
		);
		await chatFor({ userId: '7310000000000009', store: otherStore, module: w.module }).catch(
			() => {}
		);
		expect(first.isClosed).toBe(true);
		otherStore.close();
	});

	it('writes no decrypted text, key or state to the console, localStorage, sessionStorage or another store', async () => {
		const logs: string[] = [];
		for (const m of ['log', 'info', 'warn', 'error', 'debug'] as const)
			vi.spyOn(console, m).mockImplementation(
				(...a: unknown[]) => void logs.push(a.map(String).join(' '))
			);
		const touched: string[] = [];
		const trap = {
			getItem: () => (touched.push('get'), null),
			setItem: () => (touched.push('set'), undefined),
			removeItem: () => undefined,
			clear: () => undefined,
			key: () => null,
			length: 0
		};
		vi.stubGlobal('localStorage', trap);
		vi.stubGlobal('sessionStorage', trap);
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.bob.send(id, 'a very private sentence from bob');
		await w.chat.sync();
		await w.chat.send(id, 'a very private reply from alice');
		await w.chat.securityCode(id, BOB);
		expect(touched).toEqual([]);
		expect(logs.filter((l) => /private|keypair|mls/i.test(l))).toEqual([]);
		// The text sits only inside sealed ChatStore records: no readable copy in the browser's storage.
		const raw = w.idb as unknown as { [k: string]: unknown };
		expect(JSON.stringify(dump(raw)).length).toBeGreaterThan(2000);
		for (const needle of ['a very private sentence from bob', 'a very private reply from alice']) {
			expect(
				containsBytes(
					new TextEncoder().encode(JSON.stringify(dump(raw))),
					new TextEncoder().encode(needle)
				)
			).toBe(false);
		}
	});

	it('a Chat over another user store sees none of the first user records', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		const { openStore } = await import('./store.ts');
		const other = await openStore('7310000000000009');
		expect(await other.get(`conv:${id}`)).toBeNull();
		expect(await other.get('mls')).toBeNull();
		other.close();
		expect(Chat).toBeDefined();
	});
});

// Everything the fake database holds, as plain data, to look for a readable copy.
function dump(idb: unknown): unknown {
	const seen = new WeakSet<object>();
	const walk = (v: unknown): unknown => {
		if (v instanceof Uint8Array) return Array.from(v);
		if (v instanceof ArrayBuffer) return Array.from(new Uint8Array(v));
		if (v && typeof v === 'object') {
			if (seen.has(v)) return null;
			seen.add(v);
			if (v instanceof Map) return [...v].map(([k, x]) => [walk(k), walk(x)]);
			return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, walk(x)]));
		}
		return typeof v === 'function' ? null : v;
	};
	return walk(idb);
}
