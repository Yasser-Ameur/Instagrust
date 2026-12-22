// Under an own key the server made up, the whole round sends nothing that writes: no certificate
// PUT, no key package POST. The round is let run to its end (not stopped at the warning, which
// would hide an upload that comes after it).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { keyPair } from '#lib/identity/fake-mls.ts';
import { world } from './chat-fakes.ts';
import { toBase64 } from './mls.ts';
import { certifyDevice, registerDevice } from './device.ts';
import { openStore } from './store.ts';
import { startChatUpkeep } from './upkeep.ts';

afterEach(() => vi.unstubAllGlobals());

async function quiet(requests: () => number): Promise<void> {
	let last = -1;
	for (let stable = 0; stable < 15;) {
		await new Promise((r) => setTimeout(r, 20));
		const now = requests();
		stable = now === last ? stable + 1 : 0;
		last = now;
	}
}

describe('the upkeep after foreign_key', () => {
	it('sends zero certificate PUTs and zero key package POSTs for the whole round', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const base = { userId: w.user, module: w.module, name: 'Mine' };
		const record = await registerDevice(store, base);
		await certifyDevice(store, base);
		w.server.oneTime = 0;
		w.server.devices[0].expires_at_ms = Date.now() + 3 * 86_400_000;
		w.server.directoryOverride = { identity_key: toBase64(keyPair().public), identity_seq: 2 };
		const warnings: boolean[] = [];
		const before = w.server.requests.length;
		const upkeep = startChatUpkeep({
			...base,
			stepUp: async () => null,
			showKit: async () => false,
			onKeyWarning: (f) => warnings.push(f)
		});
		await quiet(() => w.server.requests.length);
		await upkeep.stop();
		const sent = w.server.requests.slice(before);
		expect(warnings).toEqual([true]);
		expect(sent.some((r) => r.method === 'GET')).toBe(true);
		expect(sent.filter((r) => r.method === 'PUT' && r.url.endsWith('/certificate'))).toHaveLength(
			0
		);
		expect(sent.filter((r) => r.method === 'POST' && r.url.endsWith('/key-packages'))).toHaveLength(
			0
		);
		expect(w.server.uploads).toHaveLength(0);
		expect(record.deviceId).toBeTruthy();
	});
});
