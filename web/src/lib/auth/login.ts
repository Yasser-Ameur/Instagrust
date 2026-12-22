import { api } from '#lib/api/client.ts';
import type { Me } from '#lib/api/types.ts';
import { setMe } from './session.svelte.ts';

// POST /auth/login/password (DESIGN 4.4.3). The server sets the session cookie.
export async function logIn(username: string, password: string): Promise<Me> {
	const { me } = await api<{ me: Me }>('POST', '/auth/login/password', { username, password });
	setMe(me);
	return me;
}
