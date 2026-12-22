// The archive calls the linking and backup code makes, against the real sn-mls module that
// `npm run build:wasm` writes to web/static/wasm/: the JSON shapes it answers are the ones
// history.ts and backup.ts read, and a wrong secret or key is refused. Where the module is not
// built, the test is skipped and says so.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, expect, it } from 'vitest';
import type { ArchiveModule } from './history.ts';

const dir = fileURLToPath(new URL('../../../static/wasm/', import.meta.url));
const built = existsSync(dir + 'sn_mls.js') && existsSync(dir + 'sn_mls_bg.wasm');

async function load(): Promise<ArchiveModule & { initSync(o: { module: BufferSource }): unknown }> {
	const mod = (await import(
		/* @vite-ignore */ pathToFileURL(dir + 'sn_mls.js').href
	)) as ArchiveModule & {
		initSync(o: { module: BufferSource }): unknown;
	};
	mod.initSync({ module: readFileSync(dir + 'sn_mls_bg.wasm') });
	return mod;
}

const line = (id: string, text: string) =>
	JSON.stringify({
		conversation_id: '4100000000000001',
		group_id: 'AAAA',
		seq: 1,
		sender: { user_id: '7310000000000001', device_id: '0' },
		ts: 1,
		body: { v: 1, type: 'text', id, ts: 1, text }
	});
const pins = { '7310000000000002': { identity_key: 'A'.repeat(43) + '=', seq: 3 } };

describe.skipIf(!built)('the archives of the real sn-mls module', () => {
	it('seals a link archive to a public key and opens it with the private key only', async () => {
		const mod = await load();
		const keys = mod.archive_new_link_keys();
		expect(keys.length).toBe(64);
		const [priv, pub] = [keys.slice(0, 32), keys.slice(32)];
		const seed = crypto.getRandomValues(new Uint8Array(32));
		const lines = [line('a'.repeat(32), 'hello')];
		const seal = (to: Uint8Array, source = '2002') =>
			mod.archive_seal_link_to(
				to,
				'2001',
				source,
				'https://app.test',
				seed,
				7n,
				JSON.stringify(pins),
				JSON.stringify(lines)
			);
		const sealed = seal(pub);
		const out = JSON.parse(
			mod.archive_open_link_with(priv, '2001', '2002', 'https://app.test', sealed)
		) as {
			identity_seed: string;
			identity_seq: number;
			pins: unknown;
			messages: string[];
		};
		expect(Buffer.from(out.identity_seed, 'base64')).toEqual(Buffer.from(seed));
		expect(out.identity_seq).toBe(7);
		expect(out.pins).toEqual(pins);
		expect(out.messages).toEqual(lines);
		// What a photograph of the code holds, the public key, opens nothing, nor does any other key.
		const open = (k: Uint8Array, target = '2001', source = '2002', origin = 'https://app.test') =>
			mod.archive_open_link_with(k, target, source, origin, sealed);
		expect(() => open(pub)).toThrow();
		expect(() => open(new Uint8Array(32))).toThrow();
		expect(() => open(mod.archive_new_link_keys().slice(0, 32))).toThrow();
		// Both device ids and the origin are bound.
		expect(() => open(priv, '2003')).toThrow();
		expect(() => open(priv, '2001', '2003')).toThrow();
		expect(() => open(priv, '2001', '2002', 'https://evil.test')).toThrow();
		// A change anywhere is refused.
		const bad = sealed.slice();
		bad[bad.length - 1] ^= 1;
		expect(() =>
			mod.archive_open_link_with(priv, '2001', '2002', 'https://app.test', bad)
		).toThrow();
		// The seed is not in the ciphertext in clear.
		expect(Buffer.from(sealed).includes(Buffer.from(seed))).toBe(false);
		// The module no longer has the symmetric calls of the first build.
		expect('archive_seal_link' in mod).toBe(false);
		expect('archive_open_link' in mod).toBe(false);
	});

	it('signs the link public key with a device key and checks it under that key only', async () => {
		const mod = await load();
		const pair = mod.generate_signature_keypair();
		const key = mod.signature_public_key(pair);
		const pub = mod.archive_new_link_keys().slice(32);
		const X = 1_800_000_600_000n;
		const sig = mod.archive_sign_link_key(pair, '2001', 'https://app.test', X, pub);
		expect(sig.length).toBe(64);
		expect(mod.archive_verify_link_key(key, '2001', 'https://app.test', X, pub, sig)).toBe(true);
		expect(mod.archive_verify_link_key(key, '2001', 'https://app.test', X + 1n, pub, sig)).toBe(
			false
		);
		// Another public key, device id, origin or expiry, and another device's key, are all refused.
		const other = mod.archive_new_link_keys().slice(32);
		expect(mod.archive_verify_link_key(key, '2001', 'https://app.test', X, other, sig)).toBe(false);
		expect(mod.archive_verify_link_key(key, '2002', 'https://app.test', X, pub, sig)).toBe(false);
		expect(mod.archive_verify_link_key(key, '2001', 'https://evil.test', X, pub, sig)).toBe(false);
		const stranger = mod.signature_public_key(mod.generate_signature_keypair());
		expect(mod.archive_verify_link_key(stranger, '2001', 'https://app.test', X, pub, sig)).toBe(
			false
		);
		const bad = sig.slice();
		bad[10] ^= 1;
		expect(mod.archive_verify_link_key(key, '2001', 'https://app.test', X, pub, bad)).toBe(false);
		expect(mod.archive_verify_link_key(key, '2001', 'https://app.test', X, pub, sig.slice(1))).toBe(
			false
		);
		// A bad input is a refusal, never a crash.
		expect(() =>
			mod.archive_sign_link_key(pair, '2001', 'https://app.test', X, pub.slice(1))
		).toThrow();
	});

	it('derives a backup key that is not the recovery key and cannot open an escrow', async () => {
		const mod = await load();
		const recovery = crypto.getRandomValues(new Uint8Array(32));
		const key = mod.archive_backup_key(recovery);
		expect(key.length).toBe(32);
		expect(Buffer.from(key).equals(Buffer.from(recovery))).toBe(false);
		expect(Buffer.from(mod.archive_backup_key(recovery)).equals(Buffer.from(key))).toBe(true);
		const salt = mod.archive_new_backup_salt();
		const sealed = mod.archive_seal_backup(key, salt, JSON.stringify(pins), '[]');
		// A restore derives the same key from the recovery key the person types.
		expect(() =>
			mod.archive_open_backup(mod.archive_backup_key(recovery), salt, sealed)
		).not.toThrow();
		// The recovery key is no backup key.
		expect(() => mod.archive_open_backup(recovery, salt, sealed)).toThrow();
	});

	it('seals and opens a backup under the recovery key and its salt, and holds no seed', async () => {
		const mod = await load();
		const key = crypto.getRandomValues(new Uint8Array(32));
		const salt = mod.archive_new_backup_salt();
		expect(salt.length).toBe(16);
		const lines = [line('b'.repeat(32), 'kept')];
		const sealed = mod.archive_seal_backup(key, salt, JSON.stringify(pins), JSON.stringify(lines));
		const out = JSON.parse(mod.archive_open_backup(key, salt, sealed)) as {
			pins: unknown;
			messages: string[];
		};
		expect(out.pins).toEqual(pins);
		expect(out.messages).toEqual(lines);
		expect(Object.keys(out).sort()).toEqual(['messages', 'pins']);
		expect(() => mod.archive_open_backup(key, mod.archive_new_backup_salt(), sealed)).toThrow();
		const again = mod.archive_seal_backup(key, salt, JSON.stringify(pins), JSON.stringify(lines));
		expect(Buffer.from(again).equals(Buffer.from(sealed))).toBe(false);
	});
});
