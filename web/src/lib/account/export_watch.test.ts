import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { ExportView } from './api.ts';
import { POLL_MS, shownFrom, watchExport, type ExportShown } from './export_watch.ts';

const building: ExportView = { state: 'queued', download_url: null, expires_at: null };
const ready: ExportView = {
	state: 'ready',
	download_url: 'https://media.example.org/m/abc.tar',
	expires_at: '2027-01-26T10:00:00Z'
};

// A clock the test moves, and the timers and the visibility the watcher is given.
function world(views: (ExportView | Error)[]) {
	let now = 0;
	let hidden = false;
	const timers: { at: number; fn: () => void; ms: number }[] = [];
	let onVisible: (() => void) | null = null;
	const shown: ExportShown[] = [];
	const failures: unknown[] = [];
	const read = vi.fn(async () => {
		const next = views.shift() ?? building;
		if (next instanceof Error) throw next;
		return next;
	});
	const stop = watchExport('7', {
		read,
		onShown: (s) => shown.push(s),
		onFailure: (e) => failures.push(e),
		visible: () => !hidden,
		onVisibility: (fn) => {
			onVisible = fn;
			return () => (onVisible = null);
		},
		later: (fn, ms) => {
			const timer = { at: now + ms, fn, ms };
			timers.push(timer);
			return () => timers.splice(timers.indexOf(timer), 1);
		},
		now: () => now
	});
	return {
		read,
		shown,
		failures,
		timers,
		stop,
		hide: () => (hidden = true),
		show: () => {
			hidden = false;
			onVisible?.();
		},
		listening: () => onVisible !== null,
		advance: async (ms: number) => {
			now += ms;
			for (const t of timers.filter((t) => t.at <= now)) {
				timers.splice(timers.indexOf(t), 1);
				t.fn();
			}
			await new Promise((resolve) => setTimeout(resolve, 0));
		}
	};
}

describe('what an export view shows', () => {
	it('maps each state of the server to what the screen says', () => {
		expect(shownFrom(building)).toEqual({ kind: 'building' });
		expect(shownFrom(ready)).toEqual({
			kind: 'ready',
			url: 'https://media.example.org/m/abc.tar',
			expiresAt: '2027-01-26T10:00:00Z'
		});
		expect(shownFrom({ state: 'failed', download_url: null, expires_at: null })).toEqual({
			kind: 'failed'
		});
		expect(shownFrom({ state: 'expired', download_url: null, expires_at: null })).toEqual({
			kind: 'expired'
		});
	});

	it('shows a ready export whose link is not an http address as expired, never as a link', () => {
		expect(shownFrom({ ...ready, download_url: 'javascript:alert(1)' })).toEqual({
			kind: 'expired'
		});
	});
});

describe('watching a build', () => {
	it('reads at once, then no sooner than every 5 seconds', async () => {
		const w = world([building, building, ready]);
		await w.advance(0);
		expect(w.read).toHaveBeenCalledTimes(1);
		expect(w.timers).toHaveLength(1);
		expect(w.timers[0]!.ms).toBeGreaterThanOrEqual(5000);
		expect(POLL_MS).toBeGreaterThanOrEqual(5000);
		await w.advance(4999);
		expect(w.read).toHaveBeenCalledTimes(1);
		await w.advance(1);
		expect(w.read).toHaveBeenCalledTimes(2);
	});

	it('stops asking once the export is ready', async () => {
		const w = world([building, ready]);
		await w.advance(0);
		await w.advance(POLL_MS);
		expect(w.shown.at(-1)).toMatchObject({ kind: 'ready' });
		expect(w.timers).toHaveLength(0);
		expect(w.listening()).toBe(false);
	});

	it('does not ask while the page is hidden, and asks again when it shows', async () => {
		const w = world([building, building, building]);
		await w.advance(0);
		w.hide();
		await w.advance(POLL_MS);
		expect(w.read).toHaveBeenCalledTimes(1);
		expect(w.timers).toHaveLength(0);
		await w.advance(20_000);
		w.show();
		await w.advance(0);
		expect(w.read).toHaveBeenCalledTimes(2);
		expect(w.timers).toHaveLength(1);
	});

	it('does not read faster than every 5 seconds when the page shows again at once', async () => {
		const w = world([building, building, building]);
		await w.advance(0);
		w.hide();
		await w.advance(1000);
		w.show();
		await w.advance(0);
		expect(w.read).toHaveBeenCalledTimes(1);
		await w.advance(POLL_MS);
		expect(w.read).toHaveBeenCalledTimes(2);
	});

	it('stops at a 404 and tells the screen the export is gone', async () => {
		const w = world([new ApiFailure('not_found', 404, 'not found')]);
		await w.advance(0);
		expect(w.shown.at(-1)).toEqual({ kind: 'gone' });
		expect(w.timers).toHaveLength(0);
	});

	it('reports a failed read and tries again in 5 seconds', async () => {
		const w = world([new ApiFailure('unavailable', 0, 'down'), building]);
		await w.advance(0);
		expect(w.failures).toHaveLength(1);
		await w.advance(POLL_MS);
		expect(w.read).toHaveBeenCalledTimes(2);
	});

	it('stops for good when the session ended', async () => {
		const w = world([new ApiFailure('unauthenticated', 401, 'sign in')]);
		await w.advance(0);
		expect(w.timers).toHaveLength(0);
		expect(w.listening()).toBe(false);
	});

	it('cancels its timer and its listener when stopped', async () => {
		const w = world([building]);
		await w.advance(0);
		w.stop();
		expect(w.timers).toHaveLength(0);
		expect(w.listening()).toBe(false);
	});
});
