// A camera that cannot start always ends in a sentence with a way forward: the file picker.
import { describe, expect, it } from 'vitest';
import { CameraError, cameraProblem, openCamera } from './camera.ts';
import { REEL_NOT_VERTICAL, SWITCH_FAILED, cameraMessage } from './messages.ts';

describe('openCamera', () => {
	it('is unsupported without mediaDevices, as on a page not served over HTTPS', async () => {
		await expect(openCamera(true, 'environment', undefined)).rejects.toMatchObject({
			problem: 'unsupported'
		});
		await expect(openCamera(true, 'environment', {})).rejects.toMatchObject({
			problem: 'unsupported'
		});
	});

	it('asks for the microphone only when sound is wanted', async () => {
		const asked: MediaStreamConstraints[] = [];
		const devices = {
			getUserMedia: async (c: MediaStreamConstraints) => {
				asked.push(c);
				return {} as MediaStream;
			}
		};
		await openCamera(false, 'environment', devices);
		await openCamera(true, 'environment', devices);
		expect(asked.map((c) => c.audio)).toEqual([false, true]);
	});

	it('turns a refusal into a CameraError', async () => {
		const devices = {
			getUserMedia: async () => {
				throw new DOMException('denied', 'NotAllowedError');
			}
		};
		const e = await openCamera(true, 'environment', devices).catch((x) => x);
		expect(e).toBeInstanceOf(CameraError);
		expect(e.problem).toBe('denied');
	});
});

describe('cameraProblem', () => {
	it('reads each failure of getUserMedia', () => {
		const named = (n: string) => new DOMException('x', n);
		expect(cameraProblem(named('NotAllowedError'))).toBe('denied');
		expect(cameraProblem(named('SecurityError'))).toBe('denied');
		expect(cameraProblem(named('NotFoundError'))).toBe('missing');
		expect(cameraProblem(named('OverconstrainedError'))).toBe('missing');
		expect(cameraProblem(named('NotReadableError'))).toBe('busy');
		expect(cameraProblem(new TypeError('x'))).toBe('failed');
		expect(cameraProblem('x')).toBe('failed');
	});
});

describe('cameraMessage', () => {
	it('names the file picker as the way forward in every case', () => {
		for (const p of [
			'unsupported',
			'denied',
			'microphone',
			'missing',
			'busy',
			'stopped',
			'failed'
		] as const) {
			expect(cameraMessage(p)).toMatch(/choose a file/i);
		}
	});
});

describe('the reel warning', () => {
	it('says a square picture is not vertical either', () => {
		expect(REEL_NOT_VERTICAL).toMatch(/^The camera picture is square or wider than tall\./);
	});

	it('says plainly that switching failed and the camera that worked is back', () => {
		expect(SWITCH_FAILED).toBe('The other camera could not be opened.');
	});
});
