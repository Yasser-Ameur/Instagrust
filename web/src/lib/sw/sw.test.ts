import { describe, expect, it } from 'vitest';
import { precacheList, strategy } from './shell.ts';

const build = [
	'/_app/immutable/entry/start.abc.js',
	'/_app/immutable/entry/app.def.js',
	'/_app/immutable/assets/0.ghi.css'
];
const files = [
	'/icon.svg',
	'/m/ab/cd/abcd0123.jpg',
	'/photos/sample.webp',
	'/clip.mp4',
	'/wasm/sn_mls_bg.wasm'
];

describe('precacheList', () => {
	const list = precacheList(build, files);

	it('holds the app shell', () => {
		expect(list).toContain('/');
		expect(list).toContain('/manifest.webmanifest');
		expect(list).toContain('/icon.svg');
		for (const path of build) expect(list).toContain(path);
	});

	it('holds no media paths', () => {
		for (const path of list) {
			expect(path.startsWith('/m/')).toBe(false);
			expect(path.startsWith('/api/')).toBe(false);
			expect(path.startsWith('/wasm/')).toBe(false);
			expect(path).not.toMatch(/\.(jpe?g|png|webp|gif|avif|mp4|webm|m3u8|m4s|ts)$/);
		}
	});

	it('has no duplicates', () => {
		expect(new Set(list).size).toBe(list.length);
	});

	it('leaves out the video player and hls.js, fetched only when a video needs them', () => {
		const player = ['/_app/immutable/chunks/media-Ab12.js', '/_app/immutable/chunks/media-Cd34.js'];
		const withPlayer = precacheList([...build, ...player], files);
		for (const path of player) expect(withPlayer).not.toContain(path);
		expect(withPlayer).toContain('/_app/immutable/entry/app.def.js');
	});

	it('leaves out what only capture, reels and stories need, loaded on their first use', () => {
		const later = [
			'/_app/immutable/nodes/5.later.Ab12.js',
			'/_app/immutable/chunks/later.Cd34.js',
			'/_app/immutable/assets/5.later.Ef56.css'
		];
		const all = precacheList([...build, ...later], files);
		for (const path of later) expect(all).not.toContain(path);
		expect(all).toContain('/_app/immutable/entry/app.def.js');
	});
});

describe('strategy', () => {
	const origin = 'https://app.example.org';
	const shell = new Set(precacheList(build, files));

	it('never serves media or the API from the cache', () => {
		expect(strategy(new URL('/m/ab/cd/abcd.jpg', origin), 'no-cors', origin, shell)).toBe(
			'network'
		);
		expect(strategy(new URL('/api/v1/feed/home', origin), 'cors', origin, shell)).toBe('network');
		expect(
			strategy(new URL('https://media.example.org/m/ab/x.jpg'), 'no-cors', origin, shell)
		).toBe('network');
	});

	it('answers the one call of GET /meta from the network first, keeping the last answer', () => {
		const meta = (path: string, mode: RequestMode = 'cors') =>
			strategy(new URL(path, origin), mode, origin, shell);
		expect(meta('/api/v1/meta')).toBe('meta');
		expect(meta('/api/v1/meta?x=1')).toBe('network');
		expect(meta('/api/v1/metadata')).toBe('network');
		expect(meta('/api/v1/meta/x')).toBe('network');
		expect(strategy(new URL('https://other.example.org/api/v1/meta'), 'cors', origin, shell)).toBe(
			'network'
		);
	});

	it('leaves every Instants call to the network', () => {
		for (const path of ['/api/v1/instants', '/api/v1/instants/9/open', '/api/v1/me/instants/9'])
			for (const mode of ['cors', 'no-cors', 'navigate', 'same-origin'] as const)
				expect(strategy(new URL(path, origin), mode, origin, shell)).toBe('network');
	});

	it('serves any content hashed app file from the caches, including older versions', () => {
		expect(
			strategy(new URL('/_app/immutable/boot.1a2b3c4d.js', origin), 'no-cors', origin, shell)
		).toBe('cache');
		expect(strategy(new URL('/_app/immutable/nodes/9.old.js', origin), 'cors', origin, shell)).toBe(
			'cache'
		);
		expect(strategy(new URL('/_app/version.json', origin), 'cors', origin, shell)).toBe('network');
	});

	it('serves shell files from the cache and navigations from the shell page', () => {
		expect(strategy(new URL(build[0], origin), 'cors', origin, shell)).toBe('cache');
		expect(strategy(new URL('/u/ada', origin), 'navigate', origin, shell)).toBe('shell');
	});
});
