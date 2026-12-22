// Scanning a code with the camera (DECISIONS Revision 65, B6). A camera that is refused, missing
// or busy gives a sentence and the way on without it: type or paste the code. The scanner reads a
// frame with the browser's detector when there is one and with jsQR otherwise.
import jsQR from 'jsqr';
import { describe, expect, it } from 'vitest';
import { qrMatrix, qrPixels } from './qr.ts';
import { cameraFailure, decodeFrame, openCamera, type CameraFailureKind } from './scan.ts';

function reject(name: string) {
	return {
		getUserMedia: () => Promise.reject(Object.assign(new Error(name), { name }))
	} as unknown as MediaDevices;
}

describe('the camera', () => {
	const cases: [string, MediaDevices | undefined, CameraFailureKind][] = [
		['refused', reject('NotAllowedError'), 'denied'],
		['refused by policy', reject('SecurityError'), 'denied'],
		['absent', reject('NotFoundError'), 'none'],
		['taken by another app', reject('NotReadableError'), 'busy'],
		['not offered by the browser', undefined, 'unsupported']
	];
	for (const [name, devices, kind] of cases)
		it(`when ${name}: a sentence and the way on by typing or pasting`, async () => {
			const out = await openCamera(devices);
			expect(out.ok).toBe(false);
			if (out.ok) return;
			expect(out.kind).toBe(kind);
			expect(out.sentence).toMatch(/type or paste the code/i);
			expect(out.sentence).toMatch(/\.$/);
			expect(out.sentence).not.toMatch(/ [-–—] |[–—]/);
		});

	it('gives a sentence for a failure it does not know', () => {
		expect(cameraFailure(new Error('x')).sentence).toMatch(/type or paste the code/i);
		expect(cameraFailure('odd').kind).toBe('other');
	});

	it('opens the rear camera when it is allowed', async () => {
		let asked: MediaStreamConstraints | null = null;
		const stream = { getTracks: () => [] } as unknown as MediaStream;
		const out = await openCamera({
			getUserMedia: async (c: MediaStreamConstraints) => {
				asked = c;
				return stream;
			}
		} as unknown as MediaDevices);
		expect(out).toEqual({ ok: true, stream });
		expect(asked).toMatchObject({ video: { facingMode: { ideal: 'environment' } }, audio: false });
	});
});

describe('reading a frame', () => {
	const code = '{"d":"1","s":"x"}';
	const image = qrPixels(qrMatrix(code), 4, 4);
	const frame = { data: image.data, width: image.width, height: image.height };

	it('reads with the library when the browser has no detector', async () => {
		expect(await decodeFrame(frame, null, jsQR)).toBe(code);
	});

	it('prefers the browser detector when there is one, and falls back when it finds nothing', async () => {
		const detector = { detect: async () => [{ rawValue: 'from the browser' }] };
		expect(await decodeFrame(frame, detector, jsQR)).toBe('from the browser');
		const empty = { detect: async () => [] };
		expect(await decodeFrame(frame, empty, jsQR)).toBe(code);
		const broken = {
			detect: async () => {
				throw new Error('no');
			}
		};
		expect(await decodeFrame(frame, broken, jsQR)).toBe(code);
	});

	it('answers null for a frame with no code', async () => {
		const blank = { data: new Uint8ClampedArray(40 * 40 * 4).fill(255), width: 40, height: 40 };
		expect(await decodeFrame(blank, null, jsQR)).toBeNull();
	});
});
