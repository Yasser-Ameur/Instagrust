// What the chat upkeep found about the user's own key, for the settings page to show. Only the
// upkeep and the page's own key change write it; the page reads it and asks nothing of the user
// because of it. The state is bound to the user it was raised for, so a warning of one user is
// never shown to another even when nothing reset it in between.
const state = $state<{ userId: string | null; warning: boolean }>({ userId: null, warning: false });

export function setKeyWarning(userId: string, foreign: boolean): void {
	state.userId = userId;
	state.warning = foreign;
}

export function keyWarning(userId: string | null): boolean {
	return userId !== null && state.userId === userId && state.warning;
}

export function clearKeyWarning(): void {
	state.userId = null;
	state.warning = false;
}
