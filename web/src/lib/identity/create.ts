import type { IdentityUpload } from '#lib/api/types.ts';
import type { IdentityModule } from './wasm.ts';

// A new identity, made in the browser before the sign up request (DESIGN 4.10.2): the seed, a
// new recovery key, and the escrow of the seed under that key with a salt drawn inside sn-mls.
// Every seed gets its own recovery key, which the escrow's fixed nonce relies on. Only
// `identity` goes to the server; the seed stays in this browser and the recovery key is shown
// once on the recovery kit.
export type NewIdentity = { identity: IdentityUpload; seed: Uint8Array; recoveryKey: string };

function fromBase64(text: unknown, bytes: number): Uint8Array | null {
	if (typeof text !== 'string') return null;
	try {
		const out = Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
		if (out.length === bytes) return out;
		out.fill(0);
		return null;
	} catch {
		return null;
	}
}

// Throws an error naming the step that failed, never a value.
export function createIdentity(mod: IdentityModule): NewIdentity {
	const generated = JSON.parse(mod.generate_identity()) as Record<string, unknown>;
	const seed = fromBase64(generated.seed, 32);
	if (!seed || !fromBase64(generated.public, 32)) {
		seed?.fill(0);
		throw new Error('generate_identity answered an unexpected shape');
	}
	let recoveryKey: string;
	let escrow: Record<string, unknown>;
	// From here on the seed is zeroed on every failure.
	try {
		recoveryKey = mod.recovery_key_generate();
		const keyBytes = mod.recovery_key_parse(recoveryKey);
		try {
			escrow = JSON.parse(mod.new_identity_escrow(seed, keyBytes)) as Record<string, unknown>;
		} finally {
			keyBytes.fill(0);
		}
		if (!fromBase64(escrow.escrow, 48) || !fromBase64(escrow.escrow_salt, 16)) {
			throw new Error('new_identity_escrow answered an unexpected shape');
		}
	} catch (e) {
		seed.fill(0);
		throw e;
	}
	return {
		identity: {
			identity_key: generated.public as string,
			escrow: escrow.escrow as string,
			escrow_salt: escrow.escrow_salt as string
		},
		seed,
		recoveryKey
	};
}
