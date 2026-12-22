import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, expect, it } from 'vitest';
import { createIdentity } from './create.ts';
import type { IdentityModule } from './wasm.ts';

// The real sn-mls module that `npm run build:wasm` writes to web/static/wasm/. The web job of CI
// builds it before the tests, so the test runs there; where it is not built, it is skipped and
// says so.
const dir = fileURLToPath(new URL('../../../static/wasm/', import.meta.url));
const built = existsSync(dir + 'sn_mls.js') && existsSync(dir + 'sn_mls_bg.wasm');

type RealModule = IdentityModule & {
	initSync(opts: { module: BufferSource }): unknown;
	open_identity_escrow(escrow: Uint8Array, key: Uint8Array, salt: Uint8Array): Uint8Array;
};

async function load(): Promise<RealModule> {
	const mod = (await import(
		/* @vite-ignore */ pathToFileURL(dir + 'sn_mls.js').href
	)) as RealModule;
	mod.initSync({ module: readFileSync(dir + 'sn_mls_bg.wasm') });
	return mod;
}

const unb64 = (text: string) => new Uint8Array(Buffer.from(text, 'base64'));

// A skipped block prints nothing, so this test says why the block below did not run.
it('says when the identity tests on the real module are skipped', () => {
	if (!built)
		process.stderr.write(
			'SKIPPED: the sn-mls wasm module is not built, so the identity tests did not run. Run npm run build:wasm first.'
		);
});
describe.skipIf(!built)('identity from the real sn-mls module', () => {
	it('creates an upload whose escrow opens to the seed under the recovery key', async () => {
		const mod = await load();
		const { identity, seed, recoveryKey } = createIdentity(mod);
		expect(recoveryKey).toMatch(/^[01][0-9A-HJKMNP-TV-Z]{51}$/);
		expect(unb64(identity.identity_key)).toHaveLength(32);
		expect(unb64(identity.escrow)).toHaveLength(48);
		expect(unb64(identity.escrow_salt)).toHaveLength(16);
		const opened = mod.open_identity_escrow(
			unb64(identity.escrow),
			mod.recovery_key_parse(recoveryKey),
			unb64(identity.escrow_salt)
		);
		expect(opened).toEqual(seed);
	});
});

it.runIf(!built)('the real sn-mls module is not built: run npm run build:wasm to test it', () => {
	expect(built).toBe(false);
});
