import { api } from '#lib/api/client.ts';
import type { Conversation, Page } from '#lib/api/types.ts';

// The id of the direct conversation the viewer already has with this user, or null: none, or the
// server cannot say. It reads the server's list alone, so a profile loads none of the chat code. A
// conversation the other person left, declined or was removed from is not one to open, so the
// Message button then keeps leading to the compose page, which starts it again.
const PAGES = 8;

export async function directChatWith(userId: string, signal?: AbortSignal): Promise<string | null> {
	try {
		let cursor: string | null = null;
		for (let n = 0; n < PAGES; n++) {
			const q: string = cursor === null ? '' : `&cursor=${encodeURIComponent(cursor)}`;
			const page: Page<Conversation> = await api('GET', `/conversations?limit=50${q}`, undefined, {
				signal
			});
			const items = Array.isArray(page.items) ? page.items : [];
			const found = items.find(
				(c) =>
					c.is_direct &&
					c.members.some(
						(m) => m.user.id === userId && (m.state === 'accepted' || m.state === 'requested')
					)
			);
			if (found) return found.id;
			cursor = typeof page.next_cursor === 'string' ? page.next_cursor : null;
			if (cursor === null) return null;
		}
		return null;
	} catch {
		return null;
	}
}
