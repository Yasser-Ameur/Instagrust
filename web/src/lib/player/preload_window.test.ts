// DESIGN 4.9.6: reels preload the first segment and the poster of the next two items, the adjacent
// preload pattern of research v3 section 6.
import { describe, expect, it } from 'vitest';
import { Preloader, firstSegment, preloadWindow, variants } from './preload.ts';

describe('preloadWindow', () => {
	it('is the two items after the current one', () => {
		expect(preloadWindow(0, 10)).toEqual([1, 2]);
		expect(preloadWindow(4, 10)).toEqual([5, 6]);
	});

	it('stops at the end of the list', () => {
		expect(preloadWindow(8, 10)).toEqual([9]);
		expect(preloadWindow(9, 10)).toEqual([]);
		expect(preloadWindow(0, 1)).toEqual([]);
		expect(preloadWindow(0, 0)).toEqual([]);
	});

	it('starts at the first item before any item is current', () => {
		expect(preloadWindow(-1, 10)).toEqual([0, 1]);
	});
});

const MASTER = `#EXTM3U
#EXT-X-VERSION:7
#EXT-X-INDEPENDENT-SEGMENTS
#EXT-X-STREAM-INF:BANDWIDTH=1856000,RESOLUTION=720x1280,CODECS="avc1.640020,mp4a.40.2"
https://media.example.org/m/aa.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=944000,RESOLUTION=480x854,CODECS="avc1.4d401f,mp4a.40.2"
https://media.example.org/m/bb.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=543000,RESOLUTION=360x640
cc.m3u8
`;

const MEDIA = `#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:6
#EXT-X-PLAYLIST-TYPE:VOD
#EXT-X-MAP:URI="https://media.example.org/m/init.mp4"
#EXTINF:6.000000,
https://media.example.org/m/seg0.m4s
#EXTINF:6.000000,
https://media.example.org/m/seg1.m4s
#EXT-X-ENDLIST
`;

describe('playlists', () => {
	it('reads the variants of a master playlist, relative URIs resolved', () => {
		expect(variants(MASTER, 'https://media.example.org/m/master.m3u8')).toEqual([
			{ url: 'https://media.example.org/m/aa.m3u8', width: 720, height: 1280, bitrate: 1856000 },
			{ url: 'https://media.example.org/m/bb.m3u8', width: 480, height: 854, bitrate: 944000 },
			{ url: 'https://media.example.org/m/cc.m3u8', width: 360, height: 640, bitrate: 543000 }
		]);
	});

	it('reads the init file and the first segment of a media playlist', () => {
		expect(firstSegment(MEDIA, 'https://media.example.org/m/bb.m3u8')).toEqual([
			'https://media.example.org/m/init.mp4',
			'https://media.example.org/m/seg0.m4s'
		]);
		expect(firstSegment('#EXTM3U\n#EXTINF:6,\nseg.ts\n', 'https://h.example/a/b.m3u8')).toEqual([
			'https://h.example/a/seg.ts'
		]);
		expect(firstSegment('#EXTM3U\n', 'https://h.example/a.m3u8')).toEqual([]);
	});
});

type Call = { url: string; signal: AbortSignal | undefined };

function fakeNet() {
	const calls: Call[] = [];
	const posters: string[] = [];
	const fetcher = async (url: string, init?: RequestInit) => {
		calls.push({ url, signal: init?.signal ?? undefined });
		if (init?.signal?.aborted) throw new DOMException('aborted', 'AbortError');
		if (url.endsWith('master.m3u8')) return new Response(MASTER);
		if (url.endsWith('.m3u8')) return new Response(MEDIA);
		return new Response(new Uint8Array(4));
	};
	return { calls, posters, fetcher, image: (url: string) => void posters.push(url) };
}

const item = (n: number) => ({
	key: String(n),
	hls: `https://media.example.org/m/${n}/master.m3u8`,
	poster: `https://media.example.org/m/${n}/poster.jpg`
});

describe('Preloader', () => {
	it('fetches the poster, then the start rung playlist, its init file and first segment', async () => {
		const net = fakeNet();
		const p = new Preloader({
			plan: 'first-segment',
			fetch: net.fetcher,
			image: net.image,
			viewportWidth: () => 390
		});
		await p.keep([item(1)]);
		expect(net.posters).toEqual(['https://media.example.org/m/1/poster.jpg']);
		// Reels start at the 480 rung.
		expect(net.calls.map((c) => c.url)).toEqual([
			'https://media.example.org/m/1/master.m3u8',
			'https://media.example.org/m/bb.m3u8',
			'https://media.example.org/m/init.mp4',
			'https://media.example.org/m/seg0.m4s'
		]);
	});

	it('asks for an item once while it stays in the window, and aborts one that leaves', async () => {
		const net = fakeNet();
		const p = new Preloader({
			plan: 'first-segment',
			fetch: net.fetcher,
			image: net.image,
			viewportWidth: () => 390
		});
		await p.keep([item(1), item(2)]);
		const first = net.calls.length;
		const signalOf1 = net.calls.find((c) => c.url.includes('/1/'))!.signal!;
		await p.keep([item(2), item(3)]);
		expect(signalOf1.aborted).toBe(true);
		const again = net.calls.slice(first).map((c) => c.url);
		expect(again.some((u) => u.includes('/2/'))).toBe(false);
		expect(again.some((u) => u.includes('/3/'))).toBe(true);
		expect(net.posters.filter((u) => u.includes('/2/'))).toHaveLength(1);
		p.stop();
		expect(net.calls.find((c) => c.url.includes('/3/'))!.signal!.aborted).toBe(true);
	});

	it('holds at most two items', async () => {
		const net = fakeNet();
		const p = new Preloader({
			plan: 'first-segment',
			fetch: net.fetcher,
			image: net.image,
			viewportWidth: () => 390
		});
		await p.keep([item(1), item(2), item(3)]);
		expect(net.posters).toHaveLength(2);
	});

	it('skips a URL that is not http or https, and survives a failed fetch', async () => {
		const net = fakeNet();
		let failing = true;
		const p = new Preloader({
			plan: 'first-segment',
			fetch: async (url, init) => {
				if (failing && url.endsWith('master.m3u8')) throw new TypeError('offline');
				return net.fetcher(url, init);
			},
			image: net.image,
			viewportWidth: () => 390
		});
		await p.keep([{ key: 'x', hls: 'javascript:alert(1)', poster: 'data:image/png;base64,AA' }]);
		expect(net.posters).toEqual([]);
		await expect(p.keep([item(4)])).resolves.toBeUndefined();
		failing = false;
	});
});
