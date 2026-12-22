// What the export screen shows, and the watch that keeps it current while a build runs. The watch
// asks no more often than every 5 seconds, not at all while the page is hidden, and stops when the
// export is no longer building, gone, or the session ended.

import { ApiFailure } from '#lib/api/client.ts';
import type { ExportView } from './api.ts';

export const POLL_MS = 5000;

export type ExportShown =
	| { kind: 'none' }
	| { kind: 'building' }
	| { kind: 'ready'; url: string; expiresAt: string | null }
	| { kind: 'failed' }
	| { kind: 'expired' }
	| { kind: 'gone' };

// The address when it is an http or https one (the same rule as lib/safe-url.ts, written again so
// this module does not join that one's chunk).
function httpAddress(value: string | null): string | null {
	try {
		const url = new URL(value ?? '');
		return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
	} catch {
		return null;
	}
}

export function shownFrom(view: ExportView): ExportShown {
	switch (view.state) {
		case 'queued':
			return { kind: 'building' };
		case 'ready': {
			// A link that is not an http address is never shown as one.
			const url = httpAddress(view.download_url);
			return url ? { kind: 'ready', url, expiresAt: view.expires_at } : { kind: 'expired' };
		}
		case 'failed':
			return { kind: 'failed' };
		default:
			return { kind: 'expired' };
	}
}

export type WatchDeps = {
	read: (id: string) => Promise<ExportView>;
	onShown: (shown: ExportShown) => void;
	onFailure: (failure: unknown) => void;
	visible: () => boolean;
	onVisibility: (listener: () => void) => () => void;
	later: (fn: () => void, ms: number) => () => void;
	now: () => number;
};

export function watchExport(id: string, deps: WatchDeps): () => void {
	let done = false;
	let cancel: (() => void) | null = null;
	let lastRead = -Infinity;
	let reading = false;

	const finish = () => {
		done = true;
		cancel?.();
		cancel = null;
		stopListening();
	};

	const schedule = (ms: number) => {
		cancel?.();
		cancel = deps.later(() => {
			cancel = null;
			void run();
		}, ms);
	};

	async function run(): Promise<void> {
		if (done || reading || !deps.visible()) return;
		reading = true;
		lastRead = deps.now();
		let view: ExportView;
		try {
			view = await deps.read(id);
		} catch (e) {
			reading = false;
			if (done) return;
			if (e instanceof ApiFailure && e.status === 404) {
				deps.onShown({ kind: 'gone' });
				finish();
			} else if (e instanceof ApiFailure && e.status === 401) {
				deps.onFailure(e);
				finish();
			} else {
				deps.onFailure(e);
				schedule(POLL_MS);
			}
			return;
		}
		reading = false;
		if (done) return;
		const shown = shownFrom(view);
		deps.onShown(shown);
		if (shown.kind === 'building') schedule(POLL_MS);
		else finish();
	}

	const stopListening = deps.onVisibility(() => {
		// A read or a timer already on its way is not doubled.
		if (done || reading || cancel !== null || !deps.visible()) return;
		schedule(Math.max(0, POLL_MS - (deps.now() - lastRead)));
	});

	void run();
	return finish;
}
