// The first data of the screen the app opens on, asked for as the app's code first runs, beside
// the GET /me of the session, instead of once the screen's own module has arrived and run (about
// 600 ms later at 4x CPU on Fast 4G). A screen takes its answer with takeStart, once; Try again,
// later pages and every later visit go to the server as before. The first navigation drops what
// is left, so an answer never outlives the visit it was asked for. Nothing is asked for unless the
// browser last knew a session (markSignedIn).
//
// The paths are built here and nowhere else, so a screen asks for exactly what was started.
import { api } from '#lib/api/client.ts';
import type { Profile } from '#lib/api/types.ts';
import { isId, isUsername } from '#lib/feed/links.ts';

// A grid page holds 24 posts, a multiple of the three columns.
export const GRID_PAGE = 24;

const after = (cursor: string | null, sep: '?' | '&') =>
	cursor === null ? '' : `${sep}cursor=${encodeURIComponent(cursor)}`;

// Without a mode the server serves the user's stored default, lowered for a minor (DESIGN 4.4.3);
// every later page names the mode the first one was served in.
export const homePath = (cursor: string | null, mode: string | null = null) =>
	mode === null
		? `/feed/home${after(cursor, '?')}`
		: `/feed/home?mode=${mode}${after(cursor, '&')}`;
export const notificationsPath = (cursor: string | null) => `/notifications${after(cursor, '?')}`;
export const profilePath = (name: string) => `/users/by-username/${encodeURIComponent(name)}`;
export const gridPath = (userId: string, cursor: string | null) =>
	`/users/${userId}/posts?kind=grid&limit=${GRID_PAGE}${after(cursor, '&')}`;
export const postPath = (id: string) => `/posts/${id}`;

type Get = (path: string) => Promise<unknown>;

let started = new Map<string, Promise<unknown>>();

function start(path: string, get: Get): Promise<unknown> {
	const answer = get(path);
	// The screen reads a failure itself; until then it is not an unhandled rejection.
	answer.catch(() => {});
	started.set(path, answer);
	return answer;
}

// One path segment, decoded, or null when it does not decode.
function segment(value: string): string | null {
	try {
		return decodeURIComponent(value);
	} catch {
		return null;
	}
}

export function beginStart(pathname: string, get: Get = (p) => api('GET', p)): void {
	const parts = pathname.split('/').filter((s) => s !== '');
	if (parts.length === 0) {
		start(homePath(null), get);
	} else if (parts.length === 1 && parts[0] === 'notifications') {
		start(notificationsPath(null), get);
	} else if (parts.length === 2 && parts[0] === 'p') {
		const id = segment(parts[1]);
		if (isId(id)) start(postPath(id), get);
	} else if (parts.length === 2 && parts[0] === 'u') {
		const name = segment(parts[1]);
		if (!isUsername(name)) return;
		const visit = started;
		void start(profilePath(name), get).then(
			(value) => {
				const profile = value as Profile;
				// Only while the visit lasts, and when the grid will be shown.
				if (visit === started && profile.can_view_posts && isId(profile.user?.id))
					start(gridPath(profile.user.id, null), get);
			},
			() => {}
		);
	}
}

// The account a GET /me named since the data was asked for, null until one did. The data is handed
// out only once one has: it was asked for with the cookie of that account.
let owner: string | null = null;

// What a GET /me answered: an account other than the one before, a signed out answer (null) or a
// failure (undefined) drops the data, which may belong to another account or to none.
export function settleStart(userId: string | null | undefined): void {
	if (userId === null || userId === undefined || (owner !== null && owner !== userId)) endStart();
	else owner = userId;
}

export function takeStart<T>(path: string): Promise<T> | null {
	if (owner === null) return null;
	const answer = started.get(path);
	if (answer === undefined) return null;
	started.delete(path);
	return answer as Promise<T>;
}

export function endStart(): void {
	started = new Map();
	owner = null;
}

// Whether this browser last knew a session: a constant under a fixed key, no identity in it. A GET
// /me that names an account and a sign in set it; a sign out and a 401 from GET /me clear it. The
// start data is asked for only when it is set, so a visitor without a session sends nothing that
// would only answer 401. A signed in visitor whose storage was cleared loses the early request
// once. Storage that cannot be read (some private modes) counts as no mark.
export const SIGNED_IN = 'signed-in';

export function markSignedIn(on: boolean): void {
	try {
		if (on) localStorage.setItem(SIGNED_IN, '1');
		else localStorage.removeItem(SIGNED_IN);
	} catch {
		// Without storage there is no mark, and no early request.
	}
}

export function markedSignedIn(): boolean {
	try {
		return localStorage.getItem(SIGNED_IN) === '1';
	} catch {
		return false;
	}
}

// As the app starts: the start data, when the browser last knew a session.
export function bootStart(pathname: string, get?: Get): void {
	if (markedSignedIn()) beginStart(pathname, get);
}

if (typeof window !== 'undefined') bootStart(location.pathname);
