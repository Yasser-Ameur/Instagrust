// A signed in browser with a certified chat device, a faked server with conversation routes and a
// `Chat` over its store, for the chat screen tests. Call `vi.unstubAllGlobals()` after each test.
import { Chat } from './conversations.ts';
import { ChatHub, hex, type Peer } from './chat-hub-fakes.ts';
import { world } from './chat-fakes.ts';
import { certifyDevice, registerDevice } from './device.ts';
import { ownKeyDirectory, pinOwn } from './pins.ts';
import { openStore } from './store.ts';
import type { ChatModule } from './mls.ts';

export const ALICE = '7310000000000001';
export const BOB = '7310000000000002';
export const CARA = '7310000000000003';

const open: Chat[] = [];

// Ends every chat a test opened, so no timer of one test reaches the next.
export async function closeWorlds(): Promise<void> {
	await Promise.all(open.splice(0).map((c) => c.close()));
}

export async function chatWorld(
	options: {
		ack?: boolean;
		retryMs?: number[];
		wrapModule?: (m: () => Promise<ChatModule>) => () => Promise<ChatModule>;
	} = {}
) {
	const w = await world(1, ALICE);
	const store = await openStore(ALICE);
	const base = { userId: ALICE, module: w.module, name: 'Mine' };
	await registerDevice(store, base);
	await certifyDevice(store, base);
	await pinOwn(store, ownKeyDirectory(ALICE, w.server.key, w.server.seq));
	const hub = new ChatHub(w.server);
	hub.install();
	const clock = { t: 1_800_000_000_000 };
	const chat = await Chat.open({
		userId: ALICE,
		store,
		module: options.wrapModule ? options.wrapModule(w.module) : w.module,
		now: () => clock.t,
		sleep: async () => {},
		retryMs: options.retryMs
	});
	open.push(chat);
	if (options.ack !== false) await chat.acknowledgeStatement();
	const bob = hub.addPeer(BOB, 'Bob');
	return { ...w, store, hub, chat, bob, clock, hex };
}

export type World = Awaited<ReturnType<typeof chatWorld>>;
export type { Peer };

// The peer side of a rejoin: claims each re-add the server holds for this device and commits it.
// Returns how many it claimed.
export function servePeer(w: World, id: string): number {
	let claims = 0;
	for (const a of [...w.hub.adds]) {
		if (a.conversation_id !== id || !a.readd || a.claimed_by) continue;
		claims += 1;
		a.claimed_by = w.bob.deviceId;
		a.until = Date.now() + 60_000;
		w.bob.commit(id, (c, g) =>
			c.readd_device(
				g,
				JSON.stringify({ user_id: ALICE, device_id: a.device_id }),
				'kp',
				JSON.stringify(w.hub.allDirectories()),
				JSON.stringify(w.hub.allPins()),
				BigInt(Date.now())
			)
		);
	}
	return claims;
}

export type Call = { name: string; args: unknown[] };

// The module with every `join` and `process` call seen by `on`; a string it answers is thrown as
// the module's error instead of making the call.
export function intercept(
	on: (call: Call) => string | void,
	// Runs after a `process` that answered, with the client, as a ratchet would change its state.
	after?: (client: unknown) => void
): (m: () => Promise<ChatModule>) => () => Promise<ChatModule> {
	return (base) => async () => {
		const mod = await base();
		const wrap = (client: ReturnType<ChatModule['MlsClient']['load']>) =>
			new Proxy(client, {
				get(target, prop, receiver) {
					const v = Reflect.get(target, prop, receiver);
					if (prop === 'join' || prop === 'process')
						return (...args: unknown[]) => {
							const err = on({ name: String(prop), args });
							if (err) throw new Error(err);
							const out = (v as (...a: unknown[]) => unknown).apply(target, args);
							if (prop === 'process') after?.(target);
							return out;
						};
					return typeof v === 'function' ? v.bind(target) : v;
				}
			});
		return {
			...mod,
			MlsClient: {
				create: (k, u, d) => wrap(mod.MlsClient.create(k, u, d)),
				load: (st) => wrap(mod.MlsClient.load(st))
			}
		};
	};
}
