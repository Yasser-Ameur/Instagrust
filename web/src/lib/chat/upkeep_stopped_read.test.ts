// A stop that lands while the round reads this browser's device record: the round goes no further.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { world } from './chat-fakes.ts';
import { certifyDevice, registerDevice } from './device.ts';
import type { ChatStore } from './store.ts';
import { startChatUpkeep } from './upkeep.ts';

const hold: { armed: boolean; reached: () => void; gate: Promise<void> } = {
	armed: false,
	reached: () => {},
	gate: Promise.resolve()
};

vi.mock('./store.ts', async (original) => {
	const real = await original<typeof import('./store.ts')>();
	return {
		...real,
		openStore: async (...args: Parameters<typeof real.openStore>): Promise<ChatStore> => {
			const store = await real.openStore(...args);
			return {
				...store,
				async get(name: string) {
					if (name === 'device' && hold.armed) {
						hold.armed = false;
						hold.reached();
						await hold.gate;
					}
					return store.get(name);
				}
			};
		}
	};
});

afterEach(() => vi.unstubAllGlobals());

describe('a stop during the read of the device record', () => {
	it('lets the round make no request', async () => {
		const w = await world();
		const { openStore } = await import('./store.ts');
		const store = await openStore(w.user);
		const base = { userId: w.user, module: w.module, name: 'Mine' };
		await registerDevice(store, base);
		await certifyDevice(store, base);
		const seen: string[] = [];
		const inner = globalThis.fetch;
		vi.stubGlobal('fetch', (input: string, init?: RequestInit) => {
			seen.push(`${init?.method ?? 'GET'} ${input}`);
			return inner(input, init);
		});
		let release: () => void = () => {};
		hold.gate = new Promise<void>((r) => (release = r));
		const arrived = new Promise<void>((r) => (hold.reached = r));
		hold.armed = true;
		const upkeep = startChatUpkeep({
			...base,
			stepUp: async () => null,
			showKit: async () => true
		});
		await arrived;
		const stopping = upkeep.stop();
		release();
		await stopping;
		await new Promise((r) => setTimeout(r, 150));
		expect(seen).toEqual([]);
	});
});
