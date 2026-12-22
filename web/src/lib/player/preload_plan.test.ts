// What the reels preload fetches ahead, matched to the player that will play: the poster and the
// master playlist where the browser plays HLS itself (it picks its own variant), the requests
// hls.js makes first where hls.js plays, and nothing where nothing can play or the reader asked to
// save data.
import { describe, expect, it } from 'vitest';
import { Preloader, preloadPlan } from './preload.ts';

describe('preloadPlan', () => {
	it('fetches the poster and master for native HLS and the first segment for hls.js', () => {
		expect(preloadPlan('native', false, false)).toBe('poster-master');
		expect(preloadPlan('hls.js', false, false)).toBe('first-segment');
	});

	it('fetches nothing where no player can play, under Save-Data or reduced data', () => {
		expect(preloadPlan('none', false, false)).toBe('none');
		expect(preloadPlan('native', true, false)).toBe('none');
		expect(preloadPlan('hls.js', false, true)).toBe('none');
	});
});

describe('Preloader by plan', () => {
	const master = `#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=944000,RESOLUTION=480x854
480/index.m3u8
`;
	const media = `#EXTM3U
#EXT-X-MAP:URI="init.mp4"
#EXTINF:2,
seg0.m4s
`;
	function deps(plan: ReturnType<typeof preloadPlan>) {
		const fetched: string[] = [];
		const images: string[] = [];
		return {
			fetched,
			images,
			deps: {
				plan,
				fetch: async (url: string) => {
					fetched.push(url);
					const body = url.endsWith('master.m3u8') ? master : media;
					return new Response(body);
				},
				image: (url: string) => void images.push(url),
				viewportWidth: () => 390
			}
		};
	}
	const item = {
		key: '1',
		hls: 'https://m.test/v/1/master.m3u8',
		poster: 'https://m.test/v/1/p.jpg'
	};

	it('takes the poster and the master alone on the native path', async () => {
		const d = deps('poster-master');
		await new Preloader(d.deps).keep([item]);
		expect(d.images).toEqual([item.poster]);
		expect(d.fetched).toEqual([item.hls]);
	});

	it('takes what hls.js asks for first on its path', async () => {
		const d = deps('first-segment');
		await new Preloader(d.deps).keep([item]);
		expect(d.fetched).toEqual([
			item.hls,
			'https://m.test/v/1/480/index.m3u8',
			'https://m.test/v/1/480/init.mp4',
			'https://m.test/v/1/480/seg0.m4s'
		]);
	});

	it('takes nothing when the plan is none', async () => {
		const d = deps('none');
		await new Preloader(d.deps).keep([item]);
		expect(d.images).toEqual([]);
		expect(d.fetched).toEqual([]);
	});
});
