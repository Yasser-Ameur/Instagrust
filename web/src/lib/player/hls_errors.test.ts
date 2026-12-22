// hls.js as the player sets it up: the surface read from the element, a small forward buffer in
// reels and a back buffer everywhere, and every fatal error ending, after at most one retry of a
// segment or a media error, in the player's failure. A playlist that cannot load fails at once.
import { describe, expect, it } from 'vitest';
import { fatalAction, hlsConfig, surfaceOf } from './hls.ts';

describe('surfaceOf', () => {
	it('is reels only for an element marked reels', () => {
		const el = (surface?: string) => ({ dataset: surface ? { surface } : {} }) as HTMLVideoElement;
		expect(surfaceOf(el('reels'))).toBe('reels');
		expect(surfaceOf(el('feed'))).toBe('feed');
		expect(surfaceOf(el())).toBe('feed');
	});
});

describe('hlsConfig', () => {
	it('keeps the worker off, as the content security policy requires', () => {
		expect(hlsConfig('reels').enableWorker).toBe(false);
		expect(hlsConfig('feed').enableWorker).toBe(false);
	});

	it('buffers a little ahead in reels, more in the feed, and keeps a short back buffer', () => {
		expect(hlsConfig('reels').maxBufferLength).toBe(8);
		expect(hlsConfig('feed').maxBufferLength).toBe(20);
		expect(hlsConfig('reels').maxMaxBufferLength).toBe(8);
		expect(hlsConfig('feed').maxMaxBufferLength).toBe(20);
		expect(hlsConfig('reels').backBufferLength).toBe(10);
		expect(hlsConfig('feed').backBufferLength).toBe(10);
	});
});

describe('fatalAction', () => {
	const none = { network: false, media: false };

	it('fails at once when the playlist cannot be loaded or read', () => {
		for (const details of ['manifestLoadError', 'manifestLoadTimeOut', 'manifestParsingError'])
			expect(fatalAction('networkError', details, none)).toBe('fail');
		expect(fatalAction('networkError', 'levelLoadError', none)).toBe('fail');
	});

	it('tries a failed segment once more, then fails', () => {
		expect(fatalAction('networkError', 'fragLoadError', none)).toBe('reload');
		expect(fatalAction('networkError', 'fragLoadError', { network: true, media: false })).toBe(
			'fail'
		);
	});

	it('recovers a media error once, then fails, and fails any other error', () => {
		expect(fatalAction('mediaError', 'bufferAppendError', none)).toBe('recover');
		expect(fatalAction('mediaError', 'bufferAppendError', { network: false, media: true })).toBe(
			'fail'
		);
		expect(fatalAction('otherError', 'internalException', none)).toBe('fail');
	});
});
