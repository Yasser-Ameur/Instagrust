// A stand in for the sn-mls functions an identity change calls, for tests in Node, written from
// the message layouts of DESIGN 4.2.12 with Node's own Ed25519. A test that checks a signature
// with `verifyRotation` or `verifyCertificate` therefore checks the bytes the server verifies,
// independently of the module that signed them. The escrow is random bytes of the right length.
import { createHash, createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import type { ChangeModule } from './change.ts';

const PKCS8_ED25519 = Buffer.from('302e020100300506032b657004220420', 'hex');
const SPKI_ED25519 = Buffer.from('302a300506032b6570032100', 'hex');

const b64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');

function privateKey(seed: Uint8Array) {
	if (seed.length !== 32) throw new Error('the seed must be 32 bytes');
	return createPrivateKey({
		key: Buffer.concat([PKCS8_ED25519, Buffer.from(seed)]),
		format: 'der',
		type: 'pkcs8'
	});
}

function publicKey(key: Uint8Array) {
	return createPublicKey({
		key: Buffer.concat([SPKI_ED25519, Buffer.from(key)]),
		format: 'der',
		type: 'spki'
	});
}

// The 32 byte public key of a seed.
export function publicOf(seed: Uint8Array): Uint8Array {
	const der = createPublicKey(privateKey(seed)).export({ format: 'der', type: 'spki' });
	return new Uint8Array(der.subarray(der.length - 32));
}

function be8(value: bigint): Buffer {
	const out = Buffer.alloc(8);
	out.writeBigInt64BE(value);
	return out;
}

export function rotationMessage(userId: string, newSeq: bigint, newKey: Uint8Array): Buffer {
	return Buffer.concat([
		Buffer.from('sn-identity-rotation-v1'),
		be8(BigInt(userId)),
		be8(newSeq),
		Buffer.from(newKey)
	]);
}

export function certificateMessage(
	userId: string,
	deviceId: string,
	signatureKey: Uint8Array,
	issuedAt: bigint,
	expiresAt: bigint
): Buffer {
	return Buffer.concat([
		Buffer.from('sn-device-cert-v2'),
		be8(BigInt(userId)),
		be8(BigInt(deviceId)),
		Buffer.from(signatureKey),
		be8(issuedAt),
		be8(expiresAt)
	]);
}

export function verifyRotation(
	oldKey: Uint8Array,
	userId: string,
	newSeq: number,
	newKey: Uint8Array,
	signature: Uint8Array
): boolean {
	return verify(
		null,
		rotationMessage(userId, BigInt(newSeq), newKey),
		publicKey(oldKey),
		signature
	);
}

export function verifyCertificate(
	identityKey: Uint8Array,
	userId: string,
	deviceId: string,
	signatureKey: Uint8Array,
	issuedAt: number,
	expiresAt: number,
	certificate: Uint8Array
): boolean {
	return verify(
		null,
		certificateMessage(userId, deviceId, signatureKey, BigInt(issuedAt), BigInt(expiresAt)),
		publicKey(identityKey),
		certificate
	);
}

// A fresh seed and its public key, as raw bytes.
export function keyPair(): { seed: Uint8Array; public: Uint8Array } {
	const seed = crypto.getRandomValues(new Uint8Array(32));
	return { seed, public: publicOf(seed) };
}

const CROCKFORD = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

export function fakeModule(): ChangeModule {
	return {
		generate_identity() {
			const { seed, public: pub } = keyPair();
			return JSON.stringify({ seed: b64(seed), public: b64(pub) });
		},
		recovery_key_generate() {
			const bytes = crypto.getRandomValues(new Uint8Array(51));
			return '0' + Array.from(bytes, (b) => CROCKFORD[b % 32]).join('');
		},
		recovery_key_parse(text: string) {
			return new Uint8Array(createHash('sha256').update(text).digest());
		},
		new_identity_escrow() {
			return JSON.stringify({
				escrow: b64(crypto.getRandomValues(new Uint8Array(48))),
				escrow_salt: b64(crypto.getRandomValues(new Uint8Array(16)))
			});
		},
		sign_rotation(oldSeed, userId, newSeq, newKey) {
			return new Uint8Array(
				sign(null, rotationMessage(userId, newSeq, newKey), privateKey(oldSeed))
			);
		},
		verify_rotation(oldKey, userId, newSeq, newKey, signature) {
			return verify(null, rotationMessage(userId, newSeq, newKey), publicKey(oldKey), signature);
		},
		sign_device_certificate(seed, userId, deviceId, signatureKey, issuedAt, expiresAt) {
			return new Uint8Array(
				sign(
					null,
					certificateMessage(userId, deviceId, signatureKey, issuedAt, expiresAt),
					privateKey(seed)
				)
			);
		}
	};
}

// A rotation signature as the old key makes it, for a test that serves one.
export function signRotation(
	oldSeed: Uint8Array,
	userId: string,
	newSeq: number,
	newKey: Uint8Array
): Uint8Array {
	return new Uint8Array(
		sign(null, rotationMessage(userId, BigInt(newSeq), newKey), privateKey(oldSeed))
	);
}
