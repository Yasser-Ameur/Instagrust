// A device registers its signature key, then certifies itself with the identity seed this browser
// holds (DESIGN 4.10.2): from the session bound to the device, with no step up. Two tabs that
// register at once, and a registration whose answer was lost, end with one device row.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { verifyCertificate } from '#lib/identity/fake-mls.ts';
import { fromBase64 } from './mls.ts';
import { chatFakeModule, world } from './chat-fakes.ts';
import {
	DEVICE,
	DeviceError,
	certifyDevice,
	ensureDevice,
	keepDeviceId,
	readDevice,
	registerDevice
} from './device.ts';
import { openStore } from './store.ts';

afterEach(() => vi.unstubAllGlobals());

const NAME = 'Test browser';

describe('registering a device', () => {
	it('sends a fresh public key and a name, and keeps the key pair before it asks', async () => {
		const w = await world();
		const store = await openStore(w.user);
		let keptBeforeRequest = false;
		w.server.beforeAnswer = async (method, path) => {
			if (method === 'POST' && path === '/devices')
				keptBeforeRequest = (await readDevice(store)) !== null;
		};
		const record = await registerDevice(store, { userId: w.user, module: w.module, name: NAME });
		expect(keptBeforeRequest).toBe(true);
		const post = w.server.requests.find((r) => r.method === 'POST' && r.url === '/api/v1/devices')!;
		expect(Object.keys(post.body as object).sort()).toEqual(['name', 'signature_key']);
		expect((post.body as { name: string }).name).toBe(NAME);
		expect(w.server.devices).toHaveLength(1);
		expect(w.server.devices[0]).toMatchObject({
			state: 'pending',
			signature_key: record.publicKey
		});
		expect(record.deviceId).toBe(w.server.devices[0].id);
		expect((await readDevice(store))?.deviceId).toBe(record.deviceId);
	});

	it('is a no-op the second time', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const io = { userId: w.user, module: w.module, name: NAME };
		const a = await registerDevice(store, io);
		const b = await registerDevice(store, io);
		expect(b).toEqual(a);
		expect(w.server.count('POST', '/devices')).toBe(1);
	});

	it('leaves one device row when two tabs register at once, and both tabs hold it', async () => {
		const w = await world();
		const a = await openStore(w.user);
		const b = await openStore(w.user);
		const io = { userId: w.user, module: w.module, name: NAME };
		const [x, y] = await Promise.all([registerDevice(a, io), registerDevice(b, io)]);
		expect(w.server.devices).toHaveLength(1);
		expect(x.deviceId).toBe(y.deviceId);
		expect(x.publicKey).toBe(y.publicKey);
		expect(x.publicKey).toBe(w.server.devices[0].signature_key);
	});

	it("keeps the first tab's pair when a second tab that read nothing writes late", async () => {
		const w = await world();
		const a = await openStore(w.user);
		const b = await openStore(w.user);
		let release!: () => void;
		const gate = new Promise<void>((resolve) => (release = resolve));
		let waiting = false;
		// The second tab has read "no record" and is slow to get the module.
		const slow = async () => {
			waiting = true;
			await gate;
			return w.mod;
		};
		const late = registerDevice(b, { userId: w.user, module: slow, name: NAME });
		while (!waiting) await new Promise((resolve) => setTimeout(resolve, 5));
		const first = await registerDevice(a, { userId: w.user, module: w.module, name: NAME });
		release();
		const second = await late;
		expect(w.server.devices).toHaveLength(1);
		expect(second).toEqual(first);
		expect((await readDevice(a))?.publicKey).toBe(first.publicKey);
	});

	it('adopts the device a lost answer left, with the same key, and makes no second one', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const io = { userId: w.user, module: w.module, name: NAME };
		let lose = true;
		const real = globalThis.fetch;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const answer = await real(input, init);
			if (lose && init?.method === 'POST' && input.endsWith('/devices')) {
				lose = false;
				throw new TypeError('connection lost');
			}
			return answer;
		});
		await expect(registerDevice(store, io)).rejects.toMatchObject({ kind: 'unreachable' });
		expect(w.server.devices).toHaveLength(1);
		const record = await registerDevice(store, io);
		expect(w.server.devices).toHaveLength(1);
		expect(record.deviceId).toBe(w.server.devices[0].id);
		expect(record.publicKey).toBe(w.server.devices[0].signature_key);
	});

	it('does not adopt a device whose key is not ours', async () => {
		const w = await world();
		const store = await openStore(w.user);
		w.server.sessionDevice = '9000000000000099';
		w.server.devices.push({
			id: '9000000000000099',
			name: 'Other',
			signature_key: 'AAAA',
			certificate: null,
			issued_at_ms: null,
			expires_at_ms: null,
			created_at: '2026-01-01T00:00:00Z',
			state: 'pending'
		});
		await expect(
			registerDevice(store, { userId: w.user, module: w.module, name: NAME })
		).rejects.toMatchObject({ kind: 'bound_elsewhere' });
	});
});

describe('a device certifying itself', () => {
	async function registered() {
		const w = await world(3);
		const store = await openStore(w.user);
		const io = { userId: w.user, module: w.module, name: NAME };
		const record = await registerDevice(store, io);
		return { w, store, io, record };
	}

	it('signs with the seed this browser holds, at the identity seq the server holds', async () => {
		const { w, store, io, record } = await registered();
		const before = Date.now();
		const row = await certifyDevice(store, io);
		const put = w.server.requests.find((r) => r.method === 'PUT')!;
		const body = put.body as {
			identity_seq: number;
			issued_at_ms: number;
			expires_at_ms: number;
			certificate: string;
			password?: string | null;
		};
		expect(put.url).toBe(`/api/v1/devices/${record.deviceId}/certificate`);
		expect(body.identity_seq).toBe(3);
		expect(body.password ?? null).toBeNull();
		expect(body.issued_at_ms).toBeGreaterThanOrEqual(before);
		expect(body.expires_at_ms - body.issued_at_ms).toBeLessThanOrEqual(14 * 86_400_000);
		expect(body.expires_at_ms - body.issued_at_ms).toBeGreaterThan(13 * 86_400_000);
		// The bytes verify under the identity key with Node's own Ed25519, not our module.
		expect(
			verifyCertificate(
				fromBase64(w.server.key),
				w.user,
				record.deviceId,
				fromBase64(record.publicKey),
				body.issued_at_ms,
				body.expires_at_ms,
				fromBase64(body.certificate)
			)
		).toBe(true);
		expect(row.state).toBe('active');
		expect(w.server.devices[0].state).toBe('active');
	});

	it('stops with nothing sent when this browser holds no seed', async () => {
		const { w, store, io } = await registered();
		const seeds = w.idb.databases.get('sn-identity')!.db.stores.get('seeds')!;
		seeds.delete(w.user);
		await expect(certifyDevice(store, io)).rejects.toMatchObject({ kind: 'no_seed' });
		expect(w.server.requests.some((r) => r.method === 'PUT')).toBe(false);
	});

	it('stops with nothing sent when the seed is not the key the server holds', async () => {
		const { w, store, io } = await registered();
		w.server.base.key = Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString('base64');
		await expect(certifyDevice(store, io)).rejects.toMatchObject({ kind: 'stale' });
		expect(w.server.requests.some((r) => r.method === 'PUT')).toBe(false);
	});

	it('says so, and stores nothing, while a revoked device left the rotation due', async () => {
		const { w, store, io } = await registered();
		w.server.rotationDue = true;
		const e = await certifyDevice(store, io).catch((x: unknown) => x);
		expect(e).toBeInstanceOf(DeviceError);
		expect((e as DeviceError).kind).toBe('rotation_due');
		expect(w.server.devices[0].state).toBe('pending');
	});

	it('uses the module it is given', async () => {
		const { io } = await registered();
		expect(io.module).toBeTypeOf('function');
		expect(chatFakeModule()).toBeTruthy();
	});

	it('keepDeviceId never overwrites an id another tab kept between its read and its write', async () => {
		const w = await world();
		const a = await openStore(w.user);
		const b = await openStore(w.user);
		const pair = { keypair: 'AA==', publicKey: 'AA==', name: NAME, deviceId: null };
		await a.putIf(DEVICE, new TextEncoder().encode(JSON.stringify(pair)), null);
		let raced = false;
		const slow = {
			...a,
			async read(name: string) {
				const held = await a.read(name);
				if (!raced) {
					raced = true;
					await keepDeviceId(b, '5');
				}
				return held;
			}
		};
		await expect(keepDeviceId(slow, '6')).rejects.toMatchObject({ kind: 'bound_elsewhere' });
		expect((await readDevice(a))?.deviceId).toBe('5');
	});

	it('keepDeviceId in two tabs at once with the same id leaves that id in both', async () => {
		const w = await world();
		const a = await openStore(w.user);
		const b = await openStore(w.user);
		const pair = { keypair: 'AA==', publicKey: 'AA==', name: NAME, deviceId: null };
		await a.putIf(DEVICE, new TextEncoder().encode(JSON.stringify(pair)), null);
		const [x, y] = await Promise.all([keepDeviceId(a, '5'), keepDeviceId(b, '5')]);
		expect(x.deviceId).toBe('5');
		expect(y.deviceId).toBe('5');
		expect((await readDevice(b))?.deviceId).toBe('5');
	});

	it('registers anew with a new key when the server shows this device revoked, and drops the old records', async () => {
		const w = await world();
		const store = await openStore(w.user);
		const io = { userId: w.user, module: w.module, name: NAME };
		const first = await registerDevice(store, io);
		await certifyDevice(store, io);
		await store.put('mls', new Uint8Array([9, 9]));
		w.server.devices.find((d) => d.id === first.deviceId)!.state = 'revoked';
		w.server.sessionDevice = null;
		const { device } = await ensureDevice(store, io);
		expect(device.deviceId).not.toBe(first.deviceId);
		expect(device.publicKey).not.toBe(first.publicKey);
		expect((await readDevice(store))?.publicKey).toBe(device.publicKey);
		expect(await store.get('mls')).toBeNull();
		expect(w.server.devices.filter((d) => d.state === 'active')).toHaveLength(1);
	});
});
