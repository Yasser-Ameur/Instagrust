// Who the moderators' section is for. Kept apart from the API module, so the section's layout asks
// this question without reaching the API client and the error sentences, which the screens reach
// together: the chunk groups of the build (web/test/route_budget.json) stay as they were.

// Moderators and admins only; the same rule as the server's `Moderator` guard.
export const isModerator = (role: string | undefined): boolean =>
	role === 'moderator' || role === 'admin';

// The reports the server puts first: the two categories it pages the on call person for.
export const isUrgent = (category: string): boolean =>
	category === 'illegal_csam' || category === 'illegal_threat';

// A moderator demoted while a screen is open learns it from a 403 on a read. The section is then
// revoked: what was loaded is cleared and the screens give way to the page of an unknown address.
let revoked = false;
const heard = new Set<() => void>();

export const isRevoked = (): boolean => revoked;

export function revoke(): void {
	if (revoked) return;
	revoked = true;
	for (const fn of [...heard]) fn();
}

// Calls `fn` when the section is revoked; the answer ends the subscription.
export function onRevoke(fn: () => void): () => void {
	heard.add(fn);
	return () => heard.delete(fn);
}

// A new session or a changed role starts again.
export function resetRevoked(): void {
	revoked = false;
}

// A report an admin decides (it is about staff) is read by a moderator and decided by an admin.
export const canDecide = (item: { decided_by: string }, role: string | undefined): boolean =>
	item.decided_by !== 'admin' || role === 'admin';
