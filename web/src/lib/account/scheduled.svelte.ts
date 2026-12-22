// The date the server promised when a deletion was requested here. The request ends the session,
// so the page that made it hands the date to the sign in page, which says it once.

export const scheduled: { purgeAt: string | null } = $state({ purgeAt: null });

export function noteScheduled(purgeAt: string): void {
	scheduled.purgeAt = purgeAt;
}

export function clearScheduled(): void {
	scheduled.purgeAt = null;
}
