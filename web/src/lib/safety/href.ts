// The address of a person's profile, for the lists of the safety screens. The same check as the
// feed's profileHref (3 to 30 letters, digits, underscores or dots); it is kept here so these
// screens do not pull the feed's link module into their chunks (web/test/route_budget.json).
const USERNAME = /^[A-Za-z0-9_.]{3,30}$/;

export function personHref(username: string): string | null {
	return typeof username === 'string' && USERNAME.test(username)
		? `/u/${encodeURIComponent(username)}`
		: null;
}
