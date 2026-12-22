import { api } from '#lib/api/client.ts';
import type { Meta } from '#lib/api/types.ts';

// A successful answer is kept for the life of the app, so the shell and the sign up page send one
// GET /meta between them whenever each asks; callers that ask while it runs share it. A failure is
// never kept.
let kept: Meta | null = null;
let inflight: Promise<Meta | null> | null = null;
let refreshing: Promise<Meta | null> | null = null;

// The answer kept so far, or null before one arrived.
export function keptMeta(): Meta | null {
	return kept;
}

// GET /meta, or null when snd does not answer, so the shell still renders offline.
export function loadMeta(): Promise<Meta | null> {
	if (kept) return Promise.resolve(kept);
	inflight ??= read().finally(() => (inflight = null));
	return inflight;
}

// GET /meta again, for a page that states what the server does and is shown after the tab has been
// open a while: the answer kept so far is replaced by the new one, and when the server does not
// answer (offline) the kept one is returned, or null when there is none.
export function refreshMeta(): Promise<Meta | null> {
	refreshing ??= read()
		.then((answer) => answer ?? kept)
		.finally(() => (refreshing = null));
	return refreshing;
}

// GET /meta again each time the tab becomes visible, for a page that states what the server does:
// a tab left open while a model aged out or a setting changed is not left describing the old state.
// `apply` gets each answer; the returned function stops listening.
export function refreshMetaWhenVisible(apply: (answer: Meta | null) => void): () => void {
	const shown = () => {
		if (document.visibilityState === 'visible') void refreshMeta().then(apply);
	};
	document.addEventListener('visibilitychange', shown);
	return () => document.removeEventListener('visibilitychange', shown);
}

async function read(): Promise<Meta | null> {
	try {
		kept = await api<Meta>('GET', '/meta');
		return kept;
	} catch {
		return null;
	}
}

// The shell's read for the footer: a failed answer is asked for once more after a short wait, so
// one lost request does not leave the footer without its source link for the whole visit. Both
// reads share whatever request the sign up page has in flight.
export async function shellMeta(
	wait: (ms: number) => Promise<void> = (ms) => new Promise((r) => setTimeout(r, ms))
): Promise<Meta | null> {
	const first = await loadMeta();
	if (first !== null) return first;
	await wait(3_000);
	return loadMeta();
}
