// Adjacent preload for reels (DESIGN 4.9.6, research v3 section 6): the next two items are
// fetched ahead, so the browser's HTTP cache holds them when the reader swipes on. Nothing is kept
// in memory here: the bodies are read and dropped. Media files are immutable and cached for a year
// on the media host (DESIGN 4.6), and the service worker never caches media, so the HTTP cache is
// where they wait. An item that leaves the window has its playlist and segment fetches aborted;
// its poster is asked for as an image, which cannot be aborted, so a poster already asked for
// loads on.
//
// What is fetched follows the player that will play (preloadPlan). A browser that plays HLS
// itself picks its own variant, so only the poster and the master playlist are worth having;
// where hls.js plays, the requests it makes first (the master, the start rung's playlist, its init
// file and first segment) are fetched the same way it fetches them. Nothing is fetched where no
// player can play, or when the reader asked to save data.
import { choosePlayer, playerEnv, type PlayerChoice } from './choice.ts';
import { mediaUrl as httpUrl } from './hls.ts';
import { levelPlan, type Level } from './rungs.ts';

export const PRELOAD_AHEAD = 2;

// The indices to preload while `current` is on screen (-1 before any item is).
export function preloadWindow(current: number, length: number, ahead = PRELOAD_AHEAD): number[] {
	const out: number[] = [];
	for (let i = Math.max(0, current + 1); i < length && out.length < ahead; i++) out.push(i);
	return out;
}

function lines(text: string): string[] {
	return text.split(/\r?\n/).map((l) => l.trim());
}

function resolveUri(uri: string, base: string): string | null {
	try {
		return httpUrl(new URL(uri, base).href);
	} catch {
		return null;
	}
}

function attribute(tag: string, name: string): string | undefined {
	const m = new RegExp(`(?:^|[:,])${name}=("([^"]*)"|[^,]*)`).exec(tag);
	return m ? (m[2] ?? m[1]) : undefined;
}

export type Variant = Level & { url: string; width: number; height: number };

// The variants of a master playlist, each with its resolution and bandwidth.
export function variants(master: string, base: string): Variant[] {
	const out: Variant[] = [];
	const all = lines(master);
	all.forEach((line, i) => {
		if (!line.startsWith('#EXT-X-STREAM-INF:')) return;
		const uri = all.slice(i + 1).find((l) => l !== '' && !l.startsWith('#'));
		const url = uri ? resolveUri(uri, base) : null;
		if (!url) return;
		const [w, h] = (attribute(line, 'RESOLUTION') ?? '').split('x').map(Number);
		out.push({
			url,
			width: Number.isFinite(w) ? w : 0,
			height: Number.isFinite(h) ? h : 0,
			bitrate: Number(attribute(line, 'BANDWIDTH')) || 0
		});
	});
	return out;
}

// The init file (EXT-X-MAP), when there is one, and the first segment of a media playlist.
export function firstSegment(media: string, base: string): string[] {
	const out: string[] = [];
	for (const line of lines(media)) {
		if (line.startsWith('#EXT-X-MAP:')) {
			const uri = attribute(line.slice('#EXT-X-MAP:'.length), 'URI');
			const url = uri ? resolveUri(uri, base) : null;
			if (url) out.push(url);
		} else if (line !== '' && !line.startsWith('#')) {
			const url = resolveUri(line, base);
			if (url) out.push(url);
			break;
		}
	}
	return out;
}

export type PreloadPlan = 'none' | 'poster-master' | 'first-segment';

export function preloadPlan(
	choice: PlayerChoice,
	saveData: boolean,
	reducedData: boolean
): PreloadPlan {
	if (choice === 'none' || saveData || reducedData) return 'none';
	return choice === 'native' ? 'poster-master' : 'first-segment';
}

// The plan for this browser: its player, Save-Data and the reduced data preference.
export function pagePlan(): PreloadPlan {
	const nav = navigator as Navigator & { connection?: { saveData?: boolean } };
	const choice = choosePlayer(
		playerEnv(
			document.createElement('video'),
			nav.userAgent,
			globalThis as Parameters<typeof playerEnv>[2]
		)
	);
	const reduced = matchMedia('(prefers-reduced-data: reduce)').matches;
	return preloadPlan(choice, nav.connection?.saveData === true, reduced);
}

export type PreloadItem = { key: string; hls: string | null; poster: string | null };

type Deps = {
	plan: PreloadPlan;
	fetch: (url: string, init?: RequestInit) => Promise<Response>;
	// Starts loading an image the way the poster attribute will.
	image: (url: string) => void;
	viewportWidth: () => number;
};

export class Preloader {
	private running = new Map<string, AbortController>();
	private deps: Deps;

	constructor(deps: Deps) {
		this.deps = deps;
	}

	// Preloads these items (at most PRELOAD_AHEAD of them) and aborts every other one in flight.
	// Resolves once the new items' requests have settled; a failure is only a missed head start.
	async keep(items: PreloadItem[]): Promise<void> {
		const wanted = items.slice(0, PRELOAD_AHEAD);
		const keys = new Set(wanted.map((i) => i.key));
		for (const [key, c] of this.running) {
			if (keys.has(key)) continue;
			c.abort();
			this.running.delete(key);
		}
		const started = wanted.filter((i) => !this.running.has(i.key)).map((i) => this.load(i));
		await Promise.all(started);
	}

	stop(): void {
		for (const c of this.running.values()) c.abort();
		this.running.clear();
	}

	private async load(item: PreloadItem): Promise<void> {
		if (this.deps.plan === 'none') return;
		const c = new AbortController();
		this.running.set(item.key, c);
		const poster = httpUrl(item.poster);
		if (poster) this.deps.image(poster);
		const master = httpUrl(item.hls);
		if (!master) return;
		const get = async (url: string) => {
			const r = await this.deps.fetch(url, { signal: c.signal });
			if (!r.ok) throw new Error(`HTTP ${r.status}`);
			return r;
		};
		try {
			const text = await (await get(master)).text();
			if (this.deps.plan !== 'first-segment') return;
			const list = variants(text, master);
			const { start } = levelPlan(list, 'reels', this.deps.viewportWidth());
			if (start < 0) return;
			const playlist = list[start].url;
			for (const url of firstSegment(await (await get(playlist)).text(), playlist)) {
				// Read whole, so the bytes are in the cache, then dropped.
				await (await get(url)).arrayBuffer();
			}
		} catch {
			// Aborted, offline or refused: the player fetches it when the item comes.
		}
	}
}
