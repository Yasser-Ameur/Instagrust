// The only navigation registry: the shell renders these entries in the order of the sidebar, from
// 768 px up. On a phone up to five of them are the tabs at the foot of the screen (Home, Reels,
// Chat, Search, Profile), in the order of their `tab` field, and the others with `bar` are icon
// buttons in the top bar: New post at its start, Notifications at its end. An entry with minRole
// 'moderator' shows only to moderators and admins; an entry with `session` shows only with a
// session ('signed-in') or only without one ('signed-out'). `icon` names a path in NavIcon.svelte.
// `self` marks the user's own profile: its href is built from the username at render time.
// Signing out is on the own profile page, not here, and settings are in the sidebar's More menu
// and on the profile page. Chat is a tab and shows only where the server serves it (`feature: 'chat'`, from
// GET /meta). A moderator or an admin has Moderation after the profile.

export type NavIconName =
	| 'home'
	| 'search'
	| 'reels'
	| 'new'
	| 'notifications'
	| 'chat'
	| 'profile'
	| 'more'
	| 'moderation';

export type NavItem = {
	href: string;
	label: string;
	icon?: NavIconName;
	minRole?: 'moderator';
	session?: 'signed-in' | 'signed-out';
	self?: boolean;
	feature?: 'chat';
	// Place in the phone's tab bar, left to right; an entry with none is not a tab.
	tab?: number;
	// Shown as an icon button at the start or the end of the phone's top bar rather than as a tab.
	bar?: 'start' | 'end';
};

export const nav: NavItem[] = [
	{ href: '/', label: 'Home', icon: 'home', tab: 0 },
	{ href: '/reels', label: 'Reels', icon: 'reels', session: 'signed-in', tab: 1 },
	{ href: '/chat', label: 'Chat', icon: 'chat', session: 'signed-in', feature: 'chat', tab: 2 },
	{ href: '/search', label: 'Search', icon: 'search', session: 'signed-in', tab: 3 },
	{
		href: '/notifications',
		label: 'Notifications',
		icon: 'notifications',
		session: 'signed-in',
		bar: 'end'
	},
	{ href: '/new', label: 'New post', icon: 'new', session: 'signed-in', bar: 'start' },
	{ href: '/u/', label: 'Profile', icon: 'profile', session: 'signed-in', self: true, tab: 4 },
	{
		href: '/mod',
		label: 'Moderation',
		icon: 'moderation',
		minRole: 'moderator',
		session: 'signed-in',
		bar: 'end'
	},
	{ href: '/login', label: 'Sign in', session: 'signed-out' },
	{ href: '/signup', label: 'Sign up', session: 'signed-out' }
];
