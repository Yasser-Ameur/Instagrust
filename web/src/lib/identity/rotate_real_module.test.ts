// The rotation with the real sn-mls module that `npm run build:wasm` writes to web/static/wasm/,
// as identity_wasm.test.ts loads it: what rotateIdentity sends verifies under the crate's own
// verify_rotation and verify_device_certificate, which share the server's message layouts
// (DECISIONS Revision 43). Where the module is not built, the test is skipped and says so.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FakeIndexedDB } from './fake-indexeddb.ts';
import { FakeServer } from './fake-server.ts';
import { identitySeed, saveIdentitySeed } from './store.ts';
import { rotateIdentity } from './rotate.ts';
import type { ChangeModule } from './change.ts';

const dir = fileURLToPath(new URL('../../../static/wasm/', import.meta.url));
const built = existsSync(dir + 'sn_mls.js') && existsSync(dir + 'sn_mls_bg.wasm');

type RealModule = ChangeModule & {
	initSync(opts: { module: BufferSource }): unknown;
	generate_signature_keypair(): Uint8Array;
	signature_public_key(keypair: Uint8Array): Uint8Array;
	verify_device_certificate(
		identityKey: Uint8Array,
		userId: string,
		deviceId: string,
		signatureKey: Uint8Array,
		issuedAt: bigint,
		expiresAt: bigint,
		certificate: Uint8Array,
		nowMs: bigint
	): boolean;
};

async function load(): Promise<RealModule> {
	const mod = (await import(
		/* @vite-ignore */ pathToFileURL(dir + 'sn_mls.js').href
	)) as RealModule;
	mod.initSync({ module: readFileSync(dir + 'sn_mls_bg.wasm') });
	return mod;
}

const USER = '7310000000000001';
const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');
const unb64 = (text: string) => new Uint8Array(Buffer.from(text, 'base64'));

afterEach(() => vi.unstubAllGlobals());

describe.skipIf(!built)('a rotation signed by the real sn-mls module', () => {
	it('verifies under the old key, and its certificates under the new one', async () => {
		const mod = await load();
		vi.stubGlobal('indexedDB', new FakeIndexedDB());
		const old = JSON.parse(mod.generate_identity()) as { seed: string; public: string };
		await saveIdentitySeed(USER, unb64(old.seed));
		const deviceKey = mod.signature_public_key(mod.generate_signature_keypair());
		const server = new FakeServer(old.public, 1);
		server.devices = {
			status: 200,
			body: [{ id: '201', name: 'a', signature_key: b64(deviceKey), state: 'active' }]
		};
		server.install();
		await rotateIdentity('201', {
			userId: USER,
			password: null,
			module: async () => mod,
			showKit: async () => true
		});
		const body = server.posts('/me/identity/rotate')[0].body as {
			new_identity: { identity_key: string };
			new_seq: number;
			rotation_signature: string;
			certificates: {
				device_id: string;
				issued_at_ms: number;
				expires_at_ms: number;
				certificate: string;
			}[];
		};
		const newKey = unb64(body.new_identity.identity_key);
		expect(
			mod.verify_rotation(unb64(old.public), USER, 2n, newKey, unb64(body.rotation_signature))
		).toBe(true);
		const [c] = body.certificates;
		expect(
			mod.verify_device_certificate(
				newKey,
				USER,
				'201',
				deviceKey,
				BigInt(c.issued_at_ms),
				BigInt(c.expires_at_ms),
				unb64(c.certificate),
				BigInt(Date.now())
			)
		).toBe(true);
		expect(await identitySeed(USER)).not.toEqual(unb64(old.seed));
	});
});

it.runIf(!built)('the real sn-mls module is not built: run npm run build:wasm to test it', () => {
	expect(built).toBe(false);
});
