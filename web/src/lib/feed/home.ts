// The signed in user's home feed, kept in memory across navigations so the way back from a post
// finds it where it was. It belongs to one user: another user's sign in, or a sign out, drops it
// (home_slot.ts).
//
// The first page is asked for without a mode, so the server serves the stored default, lowered
// for a minor or while ranked is turned off (DESIGN 4.4.3), and says which mode it served. Every
// later page, a refresh included, names that mode, so no page of another mode joins the window
// and no cursor is sent to a mode it does not belong to. A switch of mode empties the feed and
// starts it again in the chosen mode. The feed also starts again, as chronological, when the
// server refuses a ranked page (422: ranked turned off, on any page), and when it serves ranked
// where ranked is not allowed (a minor, or ranked off by GET /meta): such a page is never shown
// and its cursor never sent. A refused page is said once. A first page that named ranked and
// came back as the plain feed (200, mode chronological: the server could not rank it now) is not
// a failure: it is shown as it is, once, and `takeFellBack` tells the page to say so. An expired ranked snapshot starts the
// list again from the fresh first page the server answered with.

import { ApiFailure, api } from '#lib/api/client.ts';
import type { FeedPage } from '#lib/api/types.ts';
import { homePath, takeStart } from '#lib/start_data.ts';
import { homeSlot, setHomeSlot } from './home_slot.ts';
import { snapshotExpired, type Mode } from './modes.ts';
import { FeedRestart, FeedStore, type FetchFeed } from './store.ts';

type Home = {
	owner: string;
	abort: () => void;
	store: FeedStore;
	// Whether ranked may be served to this user now (modes.ts, rankedAllowed).
	allow: () => Promise<boolean>;
	// The mode asked for while no page was served yet; null asks for the server's default.
	want: Mode | null;
	// The mode the first page was served in, named by every later page.
	served: Mode | null;
	refused: boolean;
	fellBack: boolean;
};

const current = () => homeSlot<Home>();

// The feed starts again in chronological.
function lower(home: Home, refused: boolean): never {
	home.want = 'chronological';
	home.served = null;
	if (refused) home.refused = true;
	throw new FeedRestart();
}

function fetcher(home: Home): FetchFeed {
	return async (cursor, signal) => {
		const mode = home.served ?? home.want;
		const path = homePath(cursor, mode);
		let page: FeedPage;
		try {
			page = await (takeStart<FeedPage>(path) ?? api<FeedPage>('GET', path, undefined, { signal }));
		} catch (e) {
			if (mode === 'ranked' && e instanceof ApiFailure && e.status === 422) lower(home, true);
			throw e;
		}
		const served: Mode = page.mode === 'ranked' ? 'ranked' : 'chronological';
		// A named mode is served as named, except that a first page asked ranked may come back as
		// the plain feed; any other answer is broken, shown as a failure.
		const fellBack = cursor === null && mode === 'ranked' && served === 'chronological';
		if (mode !== null && served !== mode && !fellBack)
			throw new ApiFailure('internal', 0, `asked for ${mode}, served ${page.mode}`);
		if (served === 'ranked' && !(await home.allow())) lower(home, false);
		if (snapshotExpired(cursor, page)) throw new FeedRestart(page);
		// An answer for a request the switch aborted changes nothing.
		if (!signal.aborted && home.served === null) {
			home.served = served;
			if (fellBack) home.fellBack = true;
		}
		return page;
	};
}

// The home feed of `owner`; `allow` says whether ranked may be served to them, never by default.
export function homeFeed(
	owner: string,
	allow: () => Promise<boolean> = () => Promise.resolve(false)
): FeedStore {
	let home = current();
	if (home?.owner !== owner) {
		home?.abort();
		const next = {
			owner,
			allow,
			want: null,
			served: null,
			refused: false,
			fellBack: false
		} as unknown as Home;
		next.store = new FeedStore({ fetchPage: fetcher(next) });
		next.abort = () => next.store.abort();
		setHomeSlot(next);
		home = next;
	}
	return home.store;
}

// Empties the home feed and starts it again in `mode`.
export function switchHomeMode(mode: Mode): void {
	const home = current();
	if (!home) return;
	home.want = mode;
	home.served = null;
	home.refused = false;
	home.fellBack = false;
	home.store.reset();
}

// The mode the feed's pages are served in, or asked for before the first page answers; null
// while the server's default is asked for.
export function homeMode(): Mode | null {
	const home = current();
	return home ? (home.served ?? home.want) : null;
}

// The mode the feed's pages are served in, null before the first page.
export function homeServed(): Mode | null {
	return current()?.served ?? null;
}

// True once after the server refused ranked and the feed went on as chronological.
export function takeRefused(): boolean {
	const home = current();
	const refused = home?.refused ?? false;
	if (home) home.refused = false;
	return refused;
}

// True once after a first page that named ranked was answered with the plain feed.
export function takeFellBack(): boolean {
	const home = current();
	const fell = home?.fellBack ?? false;
	if (home) home.fellBack = false;
	return fell;
}
