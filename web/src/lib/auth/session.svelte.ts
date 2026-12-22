// The signed-in user, null when signed out. Sign up and sign in set it from their answers;
// refreshMe reads GET /me. Signing out clears it and nothing else: the identity seed of this
// browser stays, because a device keeps its identity across sessions (DESIGN 4.10.2), and only
// removing the device deletes local data (THREAT-MODEL T28).

import { ApiFailure, api, onUnauthenticated } from '#lib/api/client.ts';
import type { Me, Settings } from '#lib/api/types.ts';
import { clearKeyWarning } from '#lib/chat/own_key.svelte.ts';
import { forgetKeptGrid } from '#lib/feed/kept_grid.ts';
import { forgetReplyQuote } from '#lib/notes/reply_quote.ts';
import { SIGNED_IN, endStart, markSignedIn, markedSignedIn, settleStart } from '#lib/start_data.ts';

export const me: { value: Me | null } = $state({ value: null });

// The browser's mark says signed in, but the last GET /me did not reach the server (no
// connection): the shell keeps its signed in chrome, with no identity in it, and the signed in
// pages show their retry state. Any answer of the server, or a sign in or out, ends it.
export const unconfirmed: { value: boolean } = $state({ value: false });

// Raised at every sign in, sign out and change of user: what was chosen under an earlier account
// (the sound of videos) is not this one's.
export const account = { changes: 0 };

// Set when a call of a signed in tab was refused with 401 and GET /me confirmed no session is left,
// so the sign in page can say the session ended. A sign out, a plain visit and a sign in clear or
// never set it.
export const ended: { value: boolean } = $state({ value: false });

// Raised by every write, so a GET /me that started before a sign in or out cannot overwrite it.
let generation = 0;

export function setMe(value: Me | null): void {
	generation++;
	// A sign in or out: what was asked for with the earlier cookie is not this account's.
	if (value?.user.id !== me.value?.user.id) {
		endStart();
		forgetKeptGrid();
		forgetReplyQuote();
		account.changes += 1;
	}
	markSignedIn(value !== null);
	unconfirmed.value = false;
	if (value !== null) ended.value = false;
	me.value = value;
}

// The GET /me in flight and the generation it started in: a refresh asked for while it runs, with
// no sign in or out in between, shares it, so a cold load sends one GET /me however many parts of
// the page ask.
let inflight: { generation: number; answer: Promise<Me | null> } | null = null;

// A 401 means signed out. Any other failure leaves the user as they were and is thrown.
export function refreshMe(): Promise<Me | null> {
	if (inflight && inflight.generation === generation) return inflight.answer;
	const answer = readMe();
	const entry = { generation, answer };
	inflight = entry;
	const clear = () => {
		if (inflight === entry) inflight = null;
	};
	answer.then(clear, clear);
	return answer;
}

async function readMe(): Promise<Me | null> {
	const started = generation;
	let fresh: Me | null;
	try {
		fresh = await api<Me>('GET', '/me');
	} catch (e) {
		if (!(e instanceof ApiFailure && e.status === 401)) {
			settleStart(undefined);
			// Status 0: the request never reached the server.
			if (generation === started)
				unconfirmed.value =
					me.value === null && e instanceof ApiFailure && e.status === 0 && markedSignedIn();
			throw e;
		}
		fresh = null;
	}
	if (generation === started) {
		// A 401 ends the mark of a signed in browser; an account sets it. An answer a sign in or out
		// overtook says nothing of this browser now.
		markSignedIn(fresh !== null);
		settleStart(fresh?.user.id ?? null);
		unconfirmed.value = false;
		me.value = fresh;
	}
	return me.value;
}

// The GET /me the app sends as it starts, until the signed in pages check the session. They mount
// only once their modules have arrived, after that answer, so a check of their own would be a
// second GET /me on every cold load.
let atStart: { generation: number; answer: Promise<Me | null>; failed: boolean } | null = null;

export function startSession(): Promise<Me | null> {
	const answer = refreshMe();
	const entry = { generation, answer, failed: false };
	atStart = entry;
	answer.catch(() => (entry.failed = true));
	return answer;
}

// The start answer, used once, when no sign in or out came after it and it did not fail; otherwise
// a GET /me as refreshMe sends it. A failure is never reused, so Try again reaches the server.
export function checkSession(): Promise<Me | null> {
	const start = atStart;
	atStart = null;
	// A start answer that fails drops the start data itself (readMe).
	if (start && start.generation === generation && !start.failed) return start.answer;
	// The first data asked for beside it belongs to that answer's session: drop it too.
	endStart();
	return refreshMe();
}

// The first navigation ends the boot: the start GET /me and the start data served only the screen
// the app opened on, so a page opened later (a visit begun on /login, say) asks the server itself.
export function endBoot(): void {
	atStart = null;
	endStart();
}

export async function updateMe(patch: {
	display_name?: string;
	bio?: string;
	settings?: Partial<Settings>;
}): Promise<Me> {
	const updated = await api<Me>('PATCH', '/me', patch);
	setMe(updated);
	return updated;
}

// A session the server already ended (401) counts as signed out.
export async function signOut(): Promise<void> {
	try {
		await api<void>('POST', '/auth/logout', {});
	} catch (e) {
		if (!(e instanceof ApiFailure && e.status === 401)) throw e;
	}
	clearKeyWarning();
	ended.value = false;
	setMe(null);
}

// A sign in or out in another tab changes the signed-in mark there: a GET /me this tab still has
// in flight was asked with the old cookie, so its answer is dropped (the generation moves) and
// GET /me is asked again. Returns a function that stops watching.
export function watchSignedInMark(target: {
	addEventListener(type: 'storage', fn: (e: { key: string | null }) => void): void;
	removeEventListener(type: 'storage', fn: (e: { key: string | null }) => void): void;
}): () => void {
	const onChange = (e: { key: string | null }) => {
		if (e.key !== SIGNED_IN && e.key !== null) return;
		generation++;
		refreshMe().catch(() => {});
	};
	target.addEventListener('storage', onChange);
	return () => target.removeEventListener('storage', onChange);
}

const REFRESH_EVERY_MS = 5_000;

type VisibilitySource = {
	visibilityState: DocumentVisibilityState;
	addEventListener(type: 'visibilitychange', listener: () => void): void;
	removeEventListener(type: 'visibilitychange', listener: () => void): void;
};

type FocusSource = {
	addEventListener(type: 'focus', listener: () => void): void;
	removeEventListener(type: 'focus', listener: () => void): void;
};

// Reads GET /me again when the tab becomes visible or its window gains focus, at most once every
// 5 seconds, so a sign out or a sign in made elsewhere (another tab, an account deleted from
// another browser) shows here without any polling. Returns a function that stops watching.
export function watchVisibility(
	doc: VisibilitySource,
	now: () => number = Date.now,
	win?: FocusSource
): () => void {
	let last = -Infinity;
	const onChange = () => {
		if (doc.visibilityState !== 'visible' || now() - last < REFRESH_EVERY_MS) return;
		last = now();
		refreshMe().catch(() => {});
	};
	doc.addEventListener('visibilitychange', onChange);
	win?.addEventListener('focus', onChange);
	return () => {
		doc.removeEventListener('visibilitychange', onChange);
		win?.removeEventListener('focus', onChange);
	};
}

// Any call of a signed in tab that the server answers with 401 unauthenticated means the session
// is gone (an ended session, a deleted account): GET /me is read once, which leaves the signed in
// pages for the sign in page. A wrong password is another code and a signed out tab has nothing
// to leave. Returns a function that stops watching.
export function watchUnauthorized(): () => void {
	onUnauthenticated(() => {
		if (me.value === null) return;
		// Set before the answer, which signs the shell out and sends it to the sign in page.
		ended.value = true;
		refreshMe().then(
			(still) => {
				if (still !== null) ended.value = false;
			},
			() => {
				ended.value = false;
			}
		);
	});
	return () => onUnauthenticated(null);
}

// In the browser, learn at start whether a session exists, so the shell can show what the role
// allows, and look again when the tab comes back. A failure leaves the user as they were.
if (typeof window !== 'undefined') {
	startSession().catch(() => {});
	watchVisibility(document, Date.now, window);
	watchUnauthorized();
	watchSignedInMark(window);
}
