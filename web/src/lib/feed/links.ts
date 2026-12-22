// Every in-app link built from a server or user value goes through here: a username or an id is
// checked against its shape first, so an href never carries text the server did not promise.

// The users table check (DESIGN 4.3.1): 3 to 30 letters, digits, underscores or dots.
export const USERNAME = /^[A-Za-z0-9_.]{3,30}$/;
// Ids are decimal strings of a 64 bit integer (DESIGN 4.4.1).
const ID = /^[0-9]{1,20}$/;

export function isUsername(value: unknown): value is string {
	return typeof value === 'string' && USERNAME.test(value);
}

export function isId(value: unknown): value is string {
	return typeof value === 'string' && ID.test(value);
}

export function profileHref(username: string): string | null {
	return isUsername(username) ? `/u/${encodeURIComponent(username)}` : null;
}

export function listHref(username: string, which: 'followers' | 'following'): string | null {
	const profile = profileHref(username);
	return profile === null ? null : `${profile}/${which}`;
}

export function postHref(id: string): string | null {
	return isId(id) ? `/p/${id}` : null;
}

export function searchHref(q: string): string {
	return q === '' ? '/search' : `/search?q=${encodeURIComponent(q)}`;
}

const MAX_RETURN_PATH = 2048;
const AUTH_PAGES = ['/login', '/signup', '/logout'];

// A path that a browser reads as a path on this origin: one leading slash, then no backslash
// and no control character.
function plainPath(value: string): boolean {
	return value.startsWith('/') && !value.startsWith('//') && !/[\u0000-\u001f\u007f\\]/.test(value);
}

// A path on this origin to come back to after sign in, or null. The value is resolved first and
// the path it resolves to is what gets checked and returned: dot segments, encoded or not, can
// collapse `/.//evil.example` into `//evil.example`, which a browser reads as another host. An
// auth page is refused too, so the sign in page can never send the user elsewhere.
export function safeReturnPath(value: string | null | undefined, origin: string): string | null {
	if (typeof value !== 'string' || value.length === 0 || value.length > MAX_RETURN_PATH)
		return null;
	if (!plainPath(value)) return null;
	let url: URL;
	try {
		url = new URL(value, origin);
	} catch {
		return null;
	}
	if (url.origin !== new URL(origin).origin) return null;
	if (AUTH_PAGES.some((p) => url.pathname === p || url.pathname.startsWith(`${p}/`))) return null;
	const out = url.pathname + url.search + url.hash;
	return plainPath(out) ? out : null;
}

// The sign in page, carrying the path to return to; the home page needs none.
// `ended` adds ended=1, for a session that ended under the person.
export function loginHref(returnPath: string | null, ended = false): string {
	const query: string[] = [];
	if (returnPath !== null && returnPath !== '/')
		query.push(`next=${encodeURIComponent(returnPath)}`);
	if (ended) query.push('ended=1');
	return query.length === 0 ? '/login' : `/login?${query.join('&')}`;
}
// After sign in: the checked return path when the router can show it, and home otherwise. A path
// of this origin may still name no route (the router throws) or a page that is not found; the
// user then lands home rather than staying on the sign in page.
export async function goReturnPath(
	back: string | null,
	go: (path: string) => Promise<void>,
	notFound: () => boolean,
	home: string
): Promise<void> {
	if (back !== null) {
		try {
			await go(back);
			if (!notFound()) return;
		} catch {
			// No route for the path: home below.
		}
	}
	await go(home);
}
