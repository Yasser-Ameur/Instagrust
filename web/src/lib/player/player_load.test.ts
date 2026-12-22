// The player's code as a slide loads it: Try again and the return of the connection, driven
// without a browser.
import { describe, expect, it, vi } from 'vitest';
import { PlayerLoad, PlayerPage, type PlayerLoadDeps } from './player_load.svelte.ts';

const CHUNK = 'http://127.0.0.1/_app/immutable/chunks/media-abc.js';
const safari = () => new TypeError('Importing a module script failed.');
const named = (url: string) => new TypeError(`Failed to fetch dynamically imported module: ${url}`);

type Player = { name: string };

function setup(over: Partial<PlayerLoadDeps<Player>> = {}) {
	const deps = {
		importPlayer: vi.fn(() => Promise.reject(named(CHUNK))),
		importAt: vi.fn((url: string) => Promise.reject(named(url))),
		online: vi.fn(() => true),
		// The player chunk itself answers: what failed is something it imports.
		fetch: vi.fn(() => Promise.resolve(new Response(''))),
		timeout: () => new AbortController().signal,
		marks: () => null,
		reload: vi.fn(),
		page: new PlayerPage<Player>(),
		...over
	};
	return { load: new PlayerLoad<Player>(deps), deps };
}

describe('PlayerLoad', () => {
	it('gives the player when its code arrives', async () => {
		const { load } = setup({ importPlayer: () => Promise.resolve({ default: { name: 'p' } }) });
		await load.start();
		expect(load.player).toEqual({ name: 'p' });
		expect(load.failure).toBeNull();
	});

	it('says the slide failed when the import fails, naming the file', async () => {
		const { load } = setup();
		await load.start();
		expect(load.failure).toEqual({ kind: 'failed', url: CHUNK });
	});

	it('imports the file again under a new address on a press', async () => {
		const { load, deps } = setup();
		await load.start();
		await load.tryAgain();
		expect(deps.importAt).toHaveBeenCalledWith(`${CHUNK}?again=1`);
		expect(deps.reload).not.toHaveBeenCalled();
	});

	it('keeps a stopped slide from showing a late failure', async () => {
		let fail: (e: Error) => void = () => undefined;
		const { load } = setup({ importPlayer: () => new Promise((_done, f) => (fail = f)) });
		const started = load.start();
		load.stop();
		fail(named(CHUNK));
		await started;
		expect(load.failure).toBeNull();
	});

	it('keeps a success on the page when every slide that waited for it has gone; the next slide takes it with no request', async () => {
		const page = new PlayerPage<Player>();
		let arrive: (m: { default: Player }) => void = () => undefined;
		const importAt = vi.fn(() => new Promise<{ default: Player }>((done) => (arrive = done)));
		const a = setup({ page, importAt, online: vi.fn(() => false) });
		await a.load.start();
		vi.mocked(a.deps.online).mockReturnValue(true);
		const back = a.load.backOnline();
		a.load.stop();
		arrive({ default: { name: 'copy' } });
		await back;
		const c = setup({ page, importAt });
		await c.load.start();
		expect(c.load.player).toEqual({ name: 'copy' });
		expect(c.deps.importPlayer).not.toHaveBeenCalled();
		expect(importAt).toHaveBeenCalledOnce();
	});

	it('makes a slide that starts while an import is in flight wait for it, never importing a second copy', async () => {
		const page = new PlayerPage<Player>();
		let arrive: (m: { default: Player }) => void = () => undefined;
		const importAt = vi.fn(() => new Promise<{ default: Player }>((done) => (arrive = done)));
		const a = setup({ page, importAt });
		await a.load.start();
		const pressed = a.load.tryAgain();
		const c = setup({
			page,
			importAt,
			importPlayer: vi.fn(() => Promise.resolve({ default: { name: 'second' } }))
		});
		const started = c.load.start();
		arrive({ default: { name: 'copy' } });
		await Promise.all([pressed, started]);
		expect(c.deps.importPlayer).not.toHaveBeenCalled();
		expect(c.load.player).toEqual({ name: 'copy' });
	});

	it('never makes a slide wait on the check another slide makes of a shared failed import', async () => {
		const page = new PlayerPage<Player>();
		// Slide a's second check never answers.
		const fetch = vi.fn(() => Promise.resolve(new Response('')));
		const a = setup({ page, fetch });
		const b = setup({ page });
		await Promise.all([a.load.start(), b.load.start()]);
		fetch.mockReturnValue(new Promise<Response>(() => undefined));
		void a.load.tryAgain();
		await b.load.tryAgain();
		expect(b.load.failure).toEqual({ kind: 'failed', url: CHUNK });
	});

	it('reloads on the press after a press whose import failed again, as a failed dependency stays failed', async () => {
		// The chunk answers (kind failed), but a file it imports failed, and the browser keeps that
		// failure: a new address for the chunk alone never recovers.
		const { load, deps } = setup();
		await load.start();
		await load.tryAgain();
		expect(deps.reload).not.toHaveBeenCalled();
		await load.tryAgain();
		expect(deps.reload).toHaveBeenCalledOnce();
		expect(deps.importAt).toHaveBeenCalledOnce();
	});

	it('never reloads offline, however often the press fails', async () => {
		const { load, deps } = setup({ online: vi.fn(() => false) });
		await load.start();
		for (let i = 0; i < 3; i++) await load.tryAgain();
		expect(deps.reload).not.toHaveBeenCalled();
		expect(deps.importAt).toHaveBeenLastCalledWith(`${CHUNK}?again=3`);
	});

	it('imports the named file under a new address when the connection comes back', async () => {
		const online = vi.fn(() => false);
		const { load, deps } = setup({ online });
		await load.start();
		expect(load.failure).toEqual({ kind: 'offline', url: CHUNK });
		online.mockReturnValue(true);
		vi.mocked(deps.importAt).mockResolvedValueOnce({ default: { name: 'p' } });
		await load.backOnline();
		expect(deps.importAt).toHaveBeenCalledWith(`${CHUNK}?again=1`);
		expect(load.player).toEqual({ name: 'p' });
	});

	it('does nothing by itself when the connection comes back and no file was named; the next press reloads', async () => {
		const online = vi.fn(() => false);
		const { load, deps } = setup({ online, importPlayer: vi.fn(() => Promise.reject(safari())) });
		await load.start();
		online.mockReturnValue(true);
		await load.backOnline();
		expect(deps.importPlayer).toHaveBeenCalledOnce();
		expect(load.failure).toEqual({ kind: 'offline', url: null });
		await load.tryAgain();
		expect(deps.reload).toHaveBeenCalledOnce();
	});

	it('recovers every slide when the connection comes back, after one slide was pressed offline (ten reels)', async () => {
		// The page's slides share the attempts: an address one slide already failed, which the
		// browser keeps failed, is never asked for again by another.
		const page = new PlayerPage<Player>();
		const online = vi.fn(() => false);
		const tried: string[] = [];
		// The browser keeps a failed address failed for the page's life.
		const importAt = vi.fn((url: string) => {
			const failedBefore = tried.includes(url);
			tried.push(url);
			return online() && !failedBefore
				? Promise.resolve({ default: { name: 'p' } })
				: Promise.reject(named(url));
		});
		const reload = vi.fn();
		const shared = {
			reload,
			online,
			importAt,
			page,
			fetch: vi.fn(() => Promise.reject(new TypeError('down')))
		};
		const slides = Array.from({ length: 10 }, () => setup(shared));
		await Promise.all(slides.map(({ load }) => load.start()));
		expect(slides.every(({ load }) => load.failure?.kind === 'offline')).toBe(true);
		await slides[0].load.tryAgain();
		online.mockReturnValue(true);
		// A slide other than the pressed one hears the event first.
		await Promise.all(slides.toReversed().map(({ load }) => load.backOnline()));
		expect(slides.every(({ load }) => load.player?.name === 'p')).toBe(true);
		expect(reload).not.toHaveBeenCalled();
		expect(new Set(tried).size).toBe(tried.length);
	});

	it('never runs two copies of the player: every slide takes the one that loaded, and a new slide too', async () => {
		const page = new PlayerPage<Player>();
		const importAt = vi.fn(() => Promise.resolve({ default: { name: 'copy' } }));
		const a = setup({ page, importAt });
		const b = setup({ page, importAt });
		await Promise.all([a.load.start(), b.load.start()]);
		await Promise.all([a.load.tryAgain(), b.load.tryAgain()]);
		expect(importAt).toHaveBeenCalledOnce();
		expect(a.load.player).toBe(b.load.player);
		const c = setup({ page, importAt });
		await c.load.start();
		expect(c.deps.importPlayer).not.toHaveBeenCalled();
		expect(c.load.player).toBe(a.load.player);
	});
});

describe('PlayerLoad, its rules', () => {
	it('hears the connection come back once connected, and no more once let go', async () => {
		const online = vi.fn(() => false);
		const { load, deps } = setup({ online });
		const target = new EventTarget();
		const leave = load.connect(target);
		await vi.waitFor(() => expect(load.failure).not.toBeNull());
		online.mockReturnValue(true);
		target.dispatchEvent(new Event('online'));
		await vi.waitFor(() => expect(deps.importAt).toHaveBeenCalledWith(`${CHUNK}?again=1`));
		leave();
		target.dispatchEvent(new Event('online'));
		expect(deps.importAt).toHaveBeenCalledOnce();
	});

	it('reloads on the first press after an import on the return of the connection failed again', async () => {
		const online = vi.fn(() => false);
		const { load, deps } = setup({ online });
		await load.start();
		online.mockReturnValue(true);
		await load.backOnline();
		expect(deps.importAt).toHaveBeenCalledOnce();
		await load.tryAgain();
		expect(deps.reload).toHaveBeenCalledOnce();
		expect(deps.importAt).toHaveBeenCalledOnce();
	});

	it('asks for the usual import again on an offline press when no file was named, never a new address', async () => {
		const { load, deps } = setup({
			online: vi.fn(() => false),
			importPlayer: vi.fn(() => Promise.reject(safari()))
		});
		await load.start();
		await load.tryAgain();
		expect(deps.importPlayer).toHaveBeenCalledTimes(2);
		expect(deps.importAt).not.toHaveBeenCalled();
	});
});

describe('PlayerLoad when the style sheet failed', () => {
	const style = () =>
		new Error(
			'Unable to preload CSS for http://127.0.0.1/_app/immutable/assets/VideoPlayer.later.abc.css'
		);

	it('imports again in place when the connection comes back, every slide with one import', async () => {
		const page = new PlayerPage<Player>();
		const online = vi.fn(() => false);
		const importPlayer = vi.fn(() =>
			online() ? Promise.resolve({ default: { name: 'p' } }) : Promise.reject(style())
		);
		const slides = [setup({ page, online, importPlayer }), setup({ page, online, importPlayer })];
		await Promise.all(slides.map(({ load }) => load.start()));
		expect(slides[0].load.failure).toEqual({ kind: 'offline', url: null, fresh: true });
		online.mockReturnValue(true);
		await Promise.all(slides.map(({ load }) => load.backOnline()));
		expect(slides.every(({ load }) => load.player?.name === 'p')).toBe(true);
		expect(importPlayer).toHaveBeenCalledTimes(2);
		expect(slides[0].deps.importAt).not.toHaveBeenCalled();
	});

	it('imports again in place on every press online, never reloading', async () => {
		const { load, deps } = setup({ importPlayer: vi.fn(() => Promise.reject(style())) });
		await load.start();
		await load.tryAgain();
		await load.tryAgain();
		expect(deps.reload).not.toHaveBeenCalled();
		expect(deps.importPlayer).toHaveBeenCalledTimes(3);
		expect(deps.importAt).not.toHaveBeenCalled();
	});
});

describe('PlayerPage', () => {
	it('keeps the first player that arrives; a later one never replaces it', async () => {
		const page = new PlayerPage<Player>();
		const first = { name: 'first' };
		await page.import(() => Promise.resolve({ default: first }));
		await page.import(() => Promise.resolve({ default: { name: 'later' } }));
		expect(page.player).toBe(first);
	});
});
