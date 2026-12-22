// The short code both screens show when a device is linked (DESIGN 4.10.9, DECISIONS Revision 77).
//
// Six digits of a SHA-256 over everything the link relies on and a random value from each side.
// B commits to its value in the code, shows its digits, and only then reveals the value, so no
// side can choose its inputs after it knows the digits.

const COMMIT_LABEL = 'sn link commit v1';
const SAS_LABEL = 'sn link sas v1';
export const NONCE_BYTES = 16;

const enc = new TextEncoder();

// A two byte big endian length, then the bytes.
function frame(x: Uint8Array | string): Uint8Array {
	const bytes = typeof x === 'string' ? enc.encode(x) : x;
	const out = new Uint8Array(2 + bytes.length);
	out[0] = bytes.length >> 8;
	out[1] = bytes.length & 255;
	out.set(bytes, 2);
	return out;
}

function join(parts: Uint8Array[]): Uint8Array {
	const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
	let at = 0;
	for (const p of parts) {
		out.set(p, at);
		at += p.length;
	}
	return out;
}

async function sha256(bytes: Uint8Array): Promise<Uint8Array> {
	return new Uint8Array(await crypto.subtle.digest('SHA-256', bytes as BufferSource));
}

export const randomNonce = (): Uint8Array => crypto.getRandomValues(new Uint8Array(NONCE_BYTES));

// What B's code carries in `c`: the first 16 bytes of the hash of its value.
export async function commitmentOf(nonceB: Uint8Array): Promise<Uint8Array> {
	return (await sha256(join([frame(COMMIT_LABEL), frame(nonceB)]))).slice(0, 16);
}

export function sameBytes(a: Uint8Array, b: Uint8Array): boolean {
	if (a.length !== b.length) return false;
	let diff = 0;
	for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
	return diff === 0;
}

export type SasInput = {
	aKey: Uint8Array;
	bKey: Uint8Array;
	linkKey: Uint8Array;
	origin: string;
	expiresAt: number;
	identityKey: Uint8Array;
	identitySeq: number;
	nonceA: Uint8Array;
	nonceB: Uint8Array;
};

// "123 456": the first four bytes of the hash, modulo a million.
export async function linkDigits(i: SasInput): Promise<string> {
	const tail = new DataView(new ArrayBuffer(8 + 4));
	tail.setBigUint64(0, BigInt(i.expiresAt));
	tail.setUint32(8, i.identitySeq);
	const expiry = new Uint8Array(tail.buffer, 0, 8);
	const seq = new Uint8Array(tail.buffer, 8, 4);
	const hash = await sha256(
		join([
			frame(SAS_LABEL),
			frame(i.aKey),
			frame(i.bKey),
			frame(i.linkKey),
			frame(i.origin),
			expiry,
			frame(i.identityKey),
			seq,
			frame(i.nonceA),
			frame(i.nonceB)
		])
	);
	const six = String(new DataView(hash.buffer).getUint32(0) % 1_000_000).padStart(6, '0');
	return `${six.slice(0, 3)} ${six.slice(3)}`;
}
