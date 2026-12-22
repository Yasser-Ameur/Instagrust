import { afterEach, describe, expect, it, vi } from 'vitest';
import { readExport, requestDeletion, requestExport, restoreAccount } from './api.ts';
import { forgetExport, rememberExport, recallExport } from './remembered.ts';

afterEach(() => vi.unstubAllGlobals());

function answer(status: number, body: unknown) {
	const fetch = vi.fn(async () => new Response(JSON.stringify(body), { status }));
	vi.stubGlobal('fetch', fetch);
	return fetch;
}

const sent = (fetch: ReturnType<typeof vi.fn>) => {
	const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
	return { url, method: init.method, body: init.body ? JSON.parse(String(init.body)) : undefined };
};

describe('the privacy calls', () => {
	it('ask for an export with the empty object', async () => {
		const fetch = answer(202, { export_id: '7', state: 'queued' });
		expect(await requestExport()).toEqual({ export_id: '7', state: 'queued' });
		expect(sent(fetch)).toEqual({ url: '/api/v1/me/export', method: 'POST', body: {} });
	});

	it('read an export by its own id, escaped', async () => {
		const fetch = answer(200, { state: 'queued', download_url: null, expires_at: null });
		await readExport('7/../x');
		expect(sent(fetch).url).toBe('/api/v1/me/export/7%2F..%2Fx');
	});

	it('request a deletion with the username and the password, or null after a passkey', async () => {
		const fetch = answer(202, { purge_at: '2027-01-19T12:00:00Z' });
		expect(await requestDeletion('ada', 'secret')).toEqual({ purge_at: '2027-01-19T12:00:00Z' });
		expect(sent(fetch)).toEqual({
			url: '/api/v1/me',
			method: 'DELETE',
			body: { confirm_username: 'ada', password: 'secret' }
		});
		const again = answer(202, { purge_at: '2027-01-19T12:00:00Z' });
		await requestDeletion('ada', null);
		expect(sent(again).body).toEqual({ confirm_username: 'ada', password: null });
	});

	it('restore with the empty object and give back the account', async () => {
		const fetch = answer(200, { pending_deletion_at: null });
		expect(await restoreAccount()).toEqual({ pending_deletion_at: null });
		expect(sent(fetch)).toEqual({ url: '/api/v1/me/restore', method: 'POST', body: {} });
	});
});

describe('the export this browser asked for', () => {
	it('is remembered per account, and forgotten', () => {
		const store = new Map<string, string>();
		const storage = {
			getItem: (k: string) => store.get(k) ?? null,
			setItem: (k: string, v: string) => void store.set(k, v),
			removeItem: (k: string) => void store.delete(k)
		};
		expect(recallExport('1', storage)).toBeNull();
		rememberExport('1', '77', storage);
		expect(recallExport('1', storage)).toBe('77');
		expect(recallExport('2', storage)).toBeNull();
		forgetExport('1', storage);
		expect(recallExport('1', storage)).toBeNull();
	});

	it('reads nothing that is not an id, and survives a storage that throws', () => {
		const odd = { getItem: () => '<script>', setItem: () => {}, removeItem: () => {} };
		expect(recallExport('1', odd)).toBeNull();
		const broken = {
			getItem: () => {
				throw new Error('denied');
			},
			setItem: () => {
				throw new Error('denied');
			},
			removeItem: () => {
				throw new Error('denied');
			}
		};
		expect(recallExport('1', broken)).toBeNull();
		expect(() => rememberExport('1', '7', broken)).not.toThrow();
		expect(() => forgetExport('1', broken)).not.toThrow();
	});
});
