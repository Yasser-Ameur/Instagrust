// DESIGN 4.9.6: native HLS where the video element says it can play it, hls.js elsewhere, and on
// an iPhone native HLS only, never Media Source Extensions.
import { describe, expect, it } from 'vitest';
import { choosePlayer, isIPhone, playerEnv } from './choice.ts';

describe('choosePlayer', () => {
	it('plays natively whenever the element can play HLS', () => {
		expect(choosePlayer({ canPlayHls: 'maybe', iphone: false, mse: true })).toBe('native');
		expect(choosePlayer({ canPlayHls: 'probably', iphone: true, mse: false })).toBe('native');
	});

	it('uses hls.js where native HLS is missing and Media Source Extensions exist', () => {
		expect(choosePlayer({ canPlayHls: '', iphone: false, mse: true })).toBe('hls.js');
	});

	it('never uses Media Source Extensions on an iPhone', () => {
		expect(choosePlayer({ canPlayHls: '', iphone: true, mse: true })).toBe('none');
	});

	it('has no player without native HLS and without Media Source Extensions', () => {
		expect(choosePlayer({ canPlayHls: '', iphone: false, mse: false })).toBe('none');
	});
});

describe('isIPhone', () => {
	it('knows an iPhone or an iPod touch by its user agent', () => {
		expect(
			isIPhone(
				'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1'
			)
		).toBe(true);
		expect(isIPhone('Mozilla/5.0 (iPod touch; CPU iPhone OS 12_5 like Mac OS X)')).toBe(true);
		expect(
			isIPhone('Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 Chrome/151 Mobile')
		).toBe(false);
		// An iPad asks for the desktop site and has Media Source Extensions.
		expect(isIPhone('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15')).toBe(
			false
		);
	});
});

describe('playerEnv', () => {
	it('reads the element, the user agent and the media source of the page', () => {
		const video = {
			canPlayType: (t: string) => (t === 'application/vnd.apple.mpegurl' ? '' : 'x')
		};
		const mse = { isTypeSupported: (t: string) => t.includes('avc1') };
		expect(
			playerEnv(video, 'Mozilla/5.0 (X11; Linux x86_64) Firefox/150', { MediaSource: mse })
		).toEqual({ canPlayHls: '', iphone: false, mse: true });
		expect(playerEnv(video, 'Firefox', {})).toEqual({ canPlayHls: '', iphone: false, mse: false });
		// Safari's managed media source counts as one.
		expect(playerEnv(video, 'Firefox', { ManagedMediaSource: mse }).mse).toBe(true);
	});
});
