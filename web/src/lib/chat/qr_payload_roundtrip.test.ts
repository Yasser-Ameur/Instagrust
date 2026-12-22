// The code a new device shows (DECISIONS Revision 65, L1 to L3): it survives being drawn as a QR
// code and read back, and every code that is not one this app made, for this app, now, is refused
// with a sentence and no detail of why it is wrong beyond what the user can act on.
import jsQR from 'jsqr';
import { describe, expect, it } from 'vitest';
import { qrMatrix, qrPixels } from '#lib/components/qr.ts';
import {
	LINK_MAX_CHARS,
	LINK_TTL_MS,
	LinkError,
	makeLinkCode,
	parseLinkCode,
	type LinkErrorKind
} from './history.ts';
import { toBase64 } from './mls.ts';

const ORIGIN = 'https://app.test';
const NOW = 1_800_000_000_000;
const publicKey = new Uint8Array(32).map((_, i) => i + 1);
const key = toBase64(new Uint8Array(32).fill(9));
const signature = new Uint8Array(64).map((_, i) => 200 - i);
const made = (over: Partial<Parameters<typeof makeLinkCode>[0]> = {}) =>
	makeLinkCode({
		deviceId: '9000000000000001',
		publicKey,
		signatureKey: key,
		signature,
		origin: ORIGIN,
		now: NOW,
		commitment: new Uint8Array(16).fill(5),
		...over
	});
const ctx = { origin: ORIGIN, now: () => NOW + 1000 };

function refused(text: string, context = ctx): LinkError {
	try {
		parseLinkCode(text, context);
	} catch (e) {
		expect(e).toBeInstanceOf(LinkError);
		return e as LinkError;
	}
	throw new Error('the code was accepted');
}

describe('the link code', () => {
	it('reads back what was made', () => {
		const got = parseLinkCode(made(), ctx);
		expect(got.deviceId).toBe('9000000000000001');
		expect(got.signatureKey).toBe(key);
		expect(got.origin).toBe(ORIGIN);
		expect(got.expiresAt).toBe(NOW + LINK_TTL_MS);
		expect([...got.publicKey]).toEqual([...publicKey]);
		expect([...got.signature]).toEqual([...signature]);
	});

	it('survives being drawn as a QR code and read by the scanner library', () => {
		const code = made();
		const matrix = qrMatrix(code);
		const image = qrPixels(matrix, 4, 4);
		const read = jsQR(image.data, image.width, image.height);
		expect(read?.data).toBe(code);
		expect(parseLinkCode(read!.data, ctx).deviceId).toBe('9000000000000001');
	});

	it('draws a code a phone can scan: a modest version and a quiet zone', () => {
		const matrix = qrMatrix(made());
		// 61 modules is version 11, which holds 321 bytes at level L; the code is about 310.
		expect(matrix.length).toBeLessThanOrEqual(61);
		const image = qrPixels(matrix, 3, 4);
		expect(image.width).toBe((matrix.length + 8) * 3);
		// The border is light.
		expect(image.data[0]).toBe(255);
	});

	it('is short enough for the limit it enforces', () => {
		expect(made().length).toBeLessThan(LINK_MAX_CHARS);
	});

	const bad: [string, string, LinkErrorKind][] = [
		['text that is not a code', 'hello', 'malformed'],
		['an empty field', '', 'malformed'],
		['a code that is an array', '[1,2]', 'malformed'],
		['a code that is JSON null', 'null', 'malformed']
	];
	for (const [name, text, kind] of bad)
		it(`refuses ${name}`, () => {
			const e = refused(text);
			expect(e.kind).toBe(kind);
			expect(e.message).toMatch(/\.$/);
		});

	it('refuses a field that is missing, extra or of the wrong kind', () => {
		const good = JSON.parse(made()) as Record<string, unknown>;
		const variants: Record<string, unknown>[] = [
			{ ...good, d: undefined },
			{ ...good, k: undefined },
			{ ...good, extra: 1 },
			{ ...good, d: 12 },
			{ ...good, d: 'abc' },
			{ ...good, d: '0' },
			{ ...good, p: toBase64(new Uint8Array(31)) },
			{ ...good, p: '!!!' },
			{ ...good, p: undefined },
			{ ...good, g: undefined },
			{ ...good, g: toBase64(new Uint8Array(63)) },
			{ ...good, g: toBase64(new Uint8Array(65)) },
			{ ...good, g: key },
			{ ...good, g: '!'.repeat(88) },
			{ ...good, g: 5 },
			{ ...good, k: toBase64(new Uint8Array(33)) },
			{ ...good, x: 'soon' },
			{ ...good, x: 1.5 },
			{ ...good, o: 5 }
		];
		for (const v of variants) expect(refused(JSON.stringify(v)).kind).toBe('malformed');
	});

	it('holds no secret: a public key and a signature, and no field carries 32 bytes of a secret', () => {
		const fields = JSON.parse(made()) as Record<string, string | number>;
		expect(Object.keys(fields).sort()).toEqual(['c', 'd', 'g', 'k', 'o', 'p', 'x']);
		expect(fields.p).toBe(toBase64(publicKey));
		expect(fields.g).toBe(toBase64(signature));
	});

	it('stays scannable with the signature in it: a realistic code is at most version 11', () => {
		// A 19 digit device id and a 30 character origin, the longest a real site is likely to have.
		const code = made({
			deviceId: '1234567890123456789',
			origin: 'https://chat.longer-example.com'
		});
		const matrix = qrMatrix(code);
		expect(code.length).toBeLessThan(321);
		expect((matrix.length - 17) / 4).toBeLessThanOrEqual(11);
		const image = qrPixels(matrix, 4, 4);
		expect(jsQR(image.data, image.width, image.height)?.data).toBe(code);
	});

	it('refuses a code of the first build, which carried a secret, with its own sentence', () => {
		const old = JSON.stringify({
			d: '9000000000000001',
			s: toBase64(new Uint8Array(32).fill(7)),
			k: key,
			o: ORIGIN,
			x: NOW + LINK_TTL_MS
		});
		const e = refused(old);
		expect(e.kind).toBe('old_code');
		expect(e.message).toContain('older version of the app');
		expect(e.message).toContain('new code');
	});

	it('refuses a code that is too long, without reading it', () => {
		const long = made().slice(0, -1) + ' '.repeat(LINK_MAX_CHARS) + '}';
		const e = refused(long);
		expect(e.kind).toBe('too_long');
	});

	it('refuses a code from another origin and says so', () => {
		const e = refused(made({ origin: 'https://evil.test' }));
		expect(e.kind).toBe('other_origin');
		expect(e.message).toContain('another site');
	});

	it('refuses a code replayed after it expired, and asks for a new one', () => {
		const e = refused(made(), { origin: ORIGIN, now: () => NOW + LINK_TTL_MS + 1 });
		expect(e.kind).toBe('expired');
		expect(e.message).toContain('new code');
	});

	it('still takes a code on the last moment of its life', () => {
		expect(parseLinkCode(made(), { origin: ORIGIN, now: () => NOW + LINK_TTL_MS }).deviceId).toBe(
			'9000000000000001'
		);
	});

	it('refuses a code that claims to last longer than a code does', () => {
		const code = JSON.stringify({ ...JSON.parse(made()), x: NOW + 60 * 60_000 });
		expect(refused(code).kind).toBe('malformed');
	});

	it('takes the code with spaces around it, as a paste leaves it', () => {
		expect(parseLinkCode(`  \n${made()}\n `, ctx).deviceId).toBe('9000000000000001');
	});

	it('never says a dash in a sentence', () => {
		for (const text of ['x', made({ origin: 'https://evil.test' }), made()]) {
			try {
				parseLinkCode(text, { origin: ORIGIN, now: () => NOW + 10 * LINK_TTL_MS });
			} catch (e) {
				expect((e as Error).message).not.toMatch(/ [-–—] |[–—]/);
			}
		}
	});
});
