// The real module answers the last-resort package as a JSON string, a quoted base64 value; the
// server takes the bare base64 (DECISIONS Revision 57).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { world } from './chat-fakes.ts';
import { certifyDevice, registerDevice } from './device.ts';
import { upkeepKeyPackages } from './keypackages.ts';
import { openStore } from './store.ts';
import type { ChatModule } from './mls.ts';

afterEach(() => vi.unstubAllGlobals());

async function active(wrap?: (m: ChatModule) => ChatModule) {
	const w = await world();
	const module = wrap ? async () => wrap(await w.module()) : w.module;
	const store = await openStore(w.user);
	const base = { userId: w.user, module, name: 'Mine' };
	const record = await registerDevice(store, base);
	await certifyDevice(store, base);
	return { w, store, io: { userId: w.user, deviceId: record.deviceId, module } };
}

describe('the last-resort package', () => {
	it('is uploaded as bare base64, never as the quoted JSON string the module returns', async () => {
		const { w, store, io } = await active();
		await upkeepKeyPackages(store, io);
		const last = w.server.uploads[0].last_resort as string;
		expect(last).toMatch(/^[A-Za-z0-9+/=]+$/);
		expect(last).not.toContain('"');
	});

	it('is refused as a module failure when the module answers something that is not a string', async () => {
		const { store, io } = await active((m) => ({
			...m,
			MlsClient: {
				create: (k, u, d) => odd(m.MlsClient.create(k, u, d)),
				load: (s) => odd(m.MlsClient.load(s))
			}
		}));
		await expect(upkeepKeyPackages(store, io)).rejects.toMatchObject({ kind: 'module' });
	});
});

function odd<T extends object>(client: T): T {
	return new Proxy(client, {
		get(target, prop, receiver) {
			const v = Reflect.get(target, prop, receiver);
			if (prop === 'new_last_resort_key_package') return () => '{"not":"a string"}';
			return typeof v === 'function' ? v.bind(target) : v;
		}
	});
}
