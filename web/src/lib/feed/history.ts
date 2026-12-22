// How many entries back the browser's history stays inside the app: the in app back control goes
// back in history only then, and to its screen's logical parent otherwise (an installed app on
// iOS has no browser back button, and a link opened from outside has no app entry behind it).

let depth = 0;

export function trackNavigation(nav: { type: string; from: unknown; delta?: number }): void {
	if (nav.type === 'enter' || nav.from === null) depth = 0;
	else if (nav.type === 'popstate') depth = Math.max(0, depth + (nav.delta ?? -1));
	else depth++;
}

export function canGoBack(): boolean {
	return depth > 0;
}
