import type { Me } from '#lib/api/types.ts';
import { profileHref } from '#lib/feed/links.ts';
import type { NavIconName, NavItem } from '#lib/nav.ts';

type Role = Me['role'];

// What the server serves, from GET /meta. An entry marked with a feature shows only when it is on.
export type Features = { chat: boolean };
const NO_FEATURES: Features = { chat: false };

// Moderators and admins may see entries marked minRole 'moderator'. Without a session (role null)
// such entries stay hidden. An entry marked with a session state shows only in that state.
// `signedIn` holds a session whose role is not known (unconfirmed): the signed in entries show and
// no moderator entry does.
export function visibleNav<T extends NavItem>(
	items: readonly T[],
	role: Role | null,
	signedIn = role !== null,
	features: Features = NO_FEATURES
): T[] {
	const isModerator = role === 'moderator' || role === 'admin';
	const state = signedIn ? 'signed-in' : 'signed-out';
	return items.filter(
		(item) =>
			(item.minRole === undefined || isModerator) &&
			(item.session === undefined || item.session === state) &&
			(item.feature === undefined || features[item.feature])
	);
}

export type ShellEntry = {
	// null for the own profile while the session is unconfirmed: no username is known.
	href: string | null;
	label: string;
	icon: NavIconName | undefined;
	self: boolean;
	// Place in the phone's tab bar, and which end of the phone's top bar shows it as a button.
	tab: number | undefined;
	bar: 'start' | 'end' | undefined;
};

// The entries the shell shows to this viewer, with the own profile's href built from the
// username. A username without the users table shape gets no profile entry rather than a link
// built from it. `unconfirmed`: the browser was signed in but the server could not be reached, so
// the signed in entries show with no identity, the own profile without an href.
export function shellNav(
	items: readonly NavItem[],
	viewer: { role: Role; username: string } | null,
	unconfirmed = false,
	features: Features = NO_FEATURES
): ShellEntry[] {
	const entries: ShellEntry[] = [];
	const signedIn = viewer !== null || unconfirmed;
	for (const item of visibleNav(items, viewer?.role ?? null, signedIn, features)) {
		const href = item.self ? (viewer ? profileHref(viewer.username) : null) : item.href;
		if (href === null && viewer) continue;
		entries.push({
			href,
			label: item.label,
			icon: item.icon,
			self: item.self === true,
			tab: item.tab,
			bar: item.bar
		});
	}
	return entries;
}

// The sign in and sign up pages keep their own header (Home, Sign in, Sign up) whatever the mark
// says: the unconfirmed shell is for the app pages only.
const AUTH_PATHS = new Set(['/login', '/signup']);

// Whether the shell at `pathname` shows the signed in chrome, and its entries. `pending`: the
// account is scheduled for deletion, so the shell shows neither set of entries.
export function shellState(
	items: readonly NavItem[],
	viewer: { role: Role; username: string } | null,
	unconfirmed: boolean,
	pathname: string,
	features: Features = NO_FEATURES,
	pending = false
): { signedIn: boolean; entries: ShellEntry[] } {
	// An account scheduled for deletion reaches one screen: no entry of either set is shown.
	if (pending) return { signedIn: false, entries: [] };
	const unconfirmedShell = unconfirmed && !AUTH_PATHS.has(pathname);
	return {
		signedIn: viewer !== null || unconfirmedShell,
		entries: shellNav(items, viewer, unconfirmedShell, features)
	};
}

// The entry the page at `pathname` belongs to: the entry's own path or a path below it. Home
// matches only itself, so every other page does not light it up.
export function activeHref(entries: readonly ShellEntry[], pathname: string): string | null {
	for (const e of entries) {
		if (e.href === null) continue;
		if (pathname === e.href) return e.href;
		if (e.href !== '/' && pathname.startsWith(`${e.href}/`)) return e.href;
	}
	return null;
}

// What a phone shows: five tabs at the foot of the screen, left to right, and the rest as icon
// buttons in the top bar. From 768 px every entry is in the sidebar, in the registry's order.
export function phoneTabs(entries: readonly ShellEntry[]): ShellEntry[] {
	return entries.filter((e) => e.tab !== undefined).sort((a, b) => (a.tab ?? 0) - (b.tab ?? 0));
}

// The buttons of one end of the top bar. At the end, Notifications comes last, at the edge.
export function barButtons(entries: readonly ShellEntry[], side: 'start' | 'end'): ShellEntry[] {
	return entries
		.filter((e) => e.bar === side)
		.sort((a, b) => Number(a.icon === 'notifications') - Number(b.icon === 'notifications'));
}
