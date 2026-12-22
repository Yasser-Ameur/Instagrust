// For tests: the newest identity change record a user holds, opened, or null, as the page
// would send it again (change-store.ts keeps a numbered list per user).
import { identityChange, identityChanges, type IdentityChange } from './change-store.ts';

export async function pendingChange(userId: string): Promise<IdentityChange | null> {
	const metas = await identityChanges(userId);
	return metas.length === 0 ? null : identityChange(metas[metas.length - 1].name);
}
