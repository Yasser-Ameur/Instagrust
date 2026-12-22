// The routes whose screen draws its own top bar on a phone (components/PageBar.svelte). On these
// the shell leaves out its logo bar below 768 px, so a screen carries one bar and not two. Every
// other signed in route keeps the logo bar.

const OWN = new Set([
	'/(app)/reels',
	'/(app)/search',
	'/(app)/notifications',
	'/(app)/new',
	'/(app)/chat',
	'/(app)/chat/[id]',
	'/(app)/instants',
	'/(app)/instants/archive',
	'/(app)/instants/archive/[id]',
	'/(app)/instants/send',
	'/(app)/instants/[id]',
	'/(app)/settings/instants',
	'/(app)/p/[id]',
	'/(app)/u/[username]',
	'/(app)/settings/backup',
	'/(app)/settings/blocks',
	'/(app)/settings/devices',
	'/(app)/settings/mutes',
	'/(app)/settings/privacy',
	'/(app)/settings/profile',
	'/(app)/settings/statements',
	'/(app)/link-device'
]);

export function ownsTopBar(routeId: string | null): boolean {
	return routeId !== null && OWN.has(routeId);
}

// Home is the one screen that keeps the logo bar with the right column beside it.
export function isHome(routeId: string | null): boolean {
	return routeId === '/(app)';
}

// The reels pager runs full screen: the shell's tab bar turns black over it.
export function isImmersive(routeId: string | null): boolean {
	return routeId === '/(app)/reels';
}
