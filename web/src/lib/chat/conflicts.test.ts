// A 409 means something different on each route that can answer one, and each gets its own
// sentence; one the contract does not define gets a neutral sentence. None of them is the
// sentence about a different chat key stored in this browser, which belongs to the unlock only.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import { world } from './chat-fakes.ts';
import {
	DEVICE,
	DEVICE_SENTENCES,
	certifyDevice,
	deviceFailure,
	ensureDevice,
	readDevice,
	registerDevice,
	revokeDevice
} from './device.ts';
import { upkeepKeyPackages } from './keypackages.ts';
import { openStore } from './store.ts';

afterEach(() => vi.unstubAllGlobals());

const PLAIN = JSON.stringify({ error: { code: 'conflict', message: 'x' } });

// Answers the requests `match` accepts with a bare 409 and passes the rest to the server.
function conflictOn(match: (method: string, url: string, n: number) => boolean) {
	const real = globalThis.fetch;
	let n = 0;
	vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
		const method = init?.method ?? 'GET';
		if (match(method, String(input), ++n))
			return new Response(PLAIN, { status: 409, headers: { 'content-type': 'application/json' } });
		return real(input, init);
	});
}

const io = (w: Awaited<ReturnType<typeof world>>) => ({
	userId: w.user,
	module: w.module,
	name: 'Mine'
});

describe('409 answers', () => {
	it('says something changed, not "a different chat key", for a bare 409 on registration', async () => {
		const w = await world();
		const store = await openStore(w.user);
		conflictOn((m, u) => m === 'POST' && u.endsWith('/devices'));
		const failure = await registerDevice(store, io(w)).catch((e) => e);
		expect(failure.message).toBe(DEVICE_SENTENCES.busy);
		expect(failure.message).not.toContain('different chat key');
	});

	it('adopts silently the device its own key registered when a bare 409 loses the race', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const first = await registerDevice(store, io(w));
		// The losing tab read the record before the id was written.
		const rec = JSON.parse(new TextDecoder().decode((await store.get(DEVICE))!));
		rec.deviceId = null;
		await store.put(DEVICE, new TextEncoder().encode(JSON.stringify(rec)));
		conflictOn((m, u) => m === 'POST' && u.endsWith('/devices'));
		const second = await registerDevice(store, io(w));
		expect(second.deviceId).toBe(first.deviceId);
		expect((await readDevice(store))?.deviceId).toBe(first.deviceId);
	});

	it('says the device was already confirmed for a certificate that was not issued later', async () => {
		const w = await world();
		const store = await openStore(w.user);
		await registerDevice(store, io(w));
		conflictOn((m, u) => m === 'PUT' && u.endsWith('/certificate'));
		const failure = await certifyDevice(store, io(w)).catch((e) => e);
		expect(failure.kind).toBe('replayed');
		expect(failure.message).toBe(DEVICE_SENTENCES.replayed);
		expect(failure.message).not.toContain('different chat key');
	});

	it('lets the loser of a certification race end as an active device with no error', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const mine = io(w);
		await registerDevice(store, mine);
		await certifyDevice(store, mine);
		// This tab listed the device as pending a moment before the other tab certified it.
		const real = globalThis.fetch;
		let listed = 0;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const method = init?.method ?? 'GET';
			if (method === 'GET' && String(input).endsWith('/me/devices') && ++listed === 2) {
				const rows = await (await real(input, init)).json();
				return new Response(JSON.stringify(rows.map((r: object) => ({ ...r, state: 'pending' }))), {
					status: 200
				});
			}
			if (method === 'PUT' && String(input).endsWith('/certificate'))
				return new Response(PLAIN, { status: 409 });
			return real(input, init);
		});
		const { state } = await ensureDevice(store, mine);
		expect(state).toBe('active');
	});

	it('says something changed for a bare 409 on a key package upload, and does not call it capped', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const mine = io(w);
		const rec = await registerDevice(store, mine);
		await certifyDevice(store, mine);
		conflictOn((m, u) => m === 'POST' && u.endsWith('/key-packages'));
		const failure = await upkeepKeyPackages(store, { ...mine, deviceId: rec.deviceId }).catch(
			(e) => e
		);
		expect(failure.message).toBe(DEVICE_SENTENCES.busy);
	});

	it('says something changed for a 409 on a removal, which the contract does not define', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const rec = await registerDevice(store, io(w));
		conflictOn((m) => m === 'DELETE');
		const failure = await revokeDevice(rec.deviceId, { own: true, password: null }).catch((e) => e);
		expect(failure.message).toBe(DEVICE_SENTENCES.busy);
	});
});

// What the contract defines for a 409, route by route; every other body is the neutral sentence.
describe('a 409 body the contract does not define for its route', () => {
	const fail = (extra: Record<string, unknown> | null) =>
		new ApiFailure('conflict', 409, 'x', null, extra);
	const table: [
		route: 'register' | 'certificate' | null,
		extra: Record<string, unknown> | null,
		string
	][] = [
		['register', { limit: 'devices' }, DEVICE_SENTENCES.limit],
		['register', { rotation_due: true }, DEVICE_SENTENCES.busy],
		['register', { identity_seq: 3 }, DEVICE_SENTENCES.busy],
		['register', null, DEVICE_SENTENCES.busy],
		['certificate', { rotation_due: true }, DEVICE_SENTENCES.rotation_due],
		['certificate', { identity_seq: 3 }, DEVICE_SENTENCES.changed],
		['certificate', null, DEVICE_SENTENCES.replayed],
		['certificate', { limit: 'devices' }, DEVICE_SENTENCES.busy],
		[null, { limit: 'devices' }, DEVICE_SENTENCES.busy],
		[null, { rotation_due: true }, DEVICE_SENTENCES.busy],
		[null, { identity_seq: 3 }, DEVICE_SENTENCES.busy],
		[null, { limit: 'key_packages' }, DEVICE_SENTENCES.busy],
		[null, null, DEVICE_SENTENCES.busy]
	];
	for (const [route, extra, sentence] of table)
		it(`${route ?? 'any other route'} with ${JSON.stringify(extra)} says: ${sentence.slice(0, 30)}`, () => {
			expect(deviceFailure(fail(extra), route).message).toBe(sentence);
		});
});
