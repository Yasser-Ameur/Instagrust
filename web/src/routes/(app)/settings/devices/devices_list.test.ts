// The device list: its states, rows that keep their order and size when a call settles, taps
// ignored while a call runs and for 500 ms after, and a removal that names what it needs.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { OwnDevice } from '#lib/api/types.ts';
import { ActionGuard } from '#lib/safety/guard.ts';
import { DeviceList, askToRemove, order } from './devices.ts';
import { DEVICES_TEXT, addedWords, confirmedWords } from './words.ts';

afterEach(() => vi.unstubAllGlobals());

const DAY = 86_400_000;
const NOW = Date.parse('2026-12-18T12:00:00Z');

function device(id: string, extra: Partial<OwnDevice> = {}): OwnDevice {
	return {
		id,
		name: `Device ${id}`,
		signature_key: 'AAAA',
		certificate: 'AA==',
		issued_at_ms: NOW - DAY,
		expires_at_ms: NOW + 10 * DAY,
		created_at: new Date(NOW - Number(id) * DAY).toISOString(),
		state: 'active',
		...extra
	};
}

function server(devices: OwnDevice[]) {
	const calls: { method: string; url: string; body: unknown }[] = [];
	const gate = { hold: null as Promise<void> | null, status: 204 };
	vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
		const method = init?.method ?? 'GET';
		calls.push({ method, url, body: init?.body ? JSON.parse(init.body as string) : undefined });
		if (method === 'GET') return new Response(JSON.stringify(devices), { status: 200 });
		await gate.hold;
		return new Response(
			gate.status === 204
				? null
				: JSON.stringify({ error: { code: 'rate_limited', message: 'x' } }),
			{ status: gate.status }
		);
	});
	return { calls, gate };
}

function list(own: string | null = '1', now = { t: NOW }) {
	let changes = 0;
	const l = new DeviceList(
		() => changes++,
		() => own,
		new ActionGuard(() => now.t),
		() => now.t
	);
	return { l, now, changes: () => changes };
}

describe('loading', () => {
	it('goes from loading to the rows, this browser first and the newest next', async () => {
		server([device('3'), device('1'), device('2'), device('9', { state: 'revoked' })]);
		const { l } = list('2');
		expect(l.view().status).toBe('loading');
		await l.load();
		const v = l.view();
		expect(v.status).toBe('ready');
		expect(v.rows.map((r) => r.id)).toEqual(['2', '1', '3']);
		expect(v.rows[0].own).toBe(true);
	});

	it('shows an empty list as no rows, and a failure as one sentence with a retry', async () => {
		server([]);
		const a = list();
		await a.l.load();
		expect(a.l.view()).toMatchObject({ status: 'ready', rows: [] });
		vi.stubGlobal('fetch', async () => new Response(null, { status: 503 }));
		const b = list();
		await b.l.load();
		expect(b.l.view()).toMatchObject({ status: 'error', said: DEVICES_TEXT.failed, failed: true });
	});

	it('words the certificate and the age, with a name that is never inside a sentence', () => {
		expect(confirmedWords(NOW + 3 * DAY + 5, NOW)).toBe('Confirmed for 3 more days');
		expect(confirmedWords(NOW + 5, NOW)).toBe('Confirmation runs out today');
		expect(confirmedWords(NOW - 1, NOW)).toBe('Confirmation has run out');
		expect(confirmedWords(null, NOW)).toBe('Not confirmed yet');
		expect(addedWords(new Date(NOW - 2 * DAY).toISOString(), NOW)).toBe('Added 2 days ago');
		for (const text of Object.values(DEVICES_TEXT)) expect(text).not.toMatch(/ [-–—] |—|–/);
		expect(order([device('1')], null)[0].name).toBe('Device 1');
	});
});

describe('removing a device', () => {
	it('keeps the row in its place, marked removed, and the rows around it as they were', async () => {
		server([device('1'), device('2'), device('3')]);
		const { l } = list('1');
		await l.load();
		const before = l.view().rows.map((r) => r.id);
		await expect(l.remove('2', { password: 'pw' })).resolves.toBe('done');
		const v = l.view();
		expect(v.rows.map((r) => r.id)).toEqual(before);
		expect(v.rows.find((r) => r.id === '2')).toMatchObject({
			state: 'removed',
			stateWords: 'Removed'
		});
		expect(v.removedAny).toBe(true);
		expect(v.said).toBe(DEVICES_TEXT.removedDone);
	});

	it('sends the password for another device and nothing for this browser', async () => {
		const s = server([device('1'), device('2')]);
		const { l, now } = list('1');
		await l.load();
		await l.remove('2', { password: 'pw' });
		now.t += 600;
		await l.remove('1', { password: null });
		const deletes = s.calls.filter((c) => c.method === 'DELETE');
		expect(deletes[0]).toMatchObject({ url: '/api/v1/me/devices/2', body: { password: 'pw' } });
		expect(deletes[1]).toMatchObject({ url: '/api/v1/me/devices/1', body: undefined });
	});

	it('ignores a tap while a call runs and for 500 ms after it', async () => {
		const s = server([device('1'), device('2'), device('3')]);
		const { l, now } = list('1');
		await l.load();
		let release!: () => void;
		s.gate.hold = new Promise<void>((r) => (release = r));
		const first = l.remove('2', { password: 'pw' });
		await expect(l.remove('3', { password: 'pw' })).resolves.toBe('ignored');
		expect(l.locked()).toBe(true);
		release();
		await first;
		now.t += 499;
		await expect(l.remove('3', { password: 'pw' })).resolves.toBe('ignored');
		now.t += 2;
		await expect(l.remove('3', { password: 'pw' })).resolves.toBe('done');
		expect(s.calls.filter((c) => c.method === 'DELETE')).toHaveLength(2);
	});

	it('says why it failed, keeps the row active, and holds taps for a 429', async () => {
		const s = server([device('1'), device('2')]);
		s.gate.status = 429;
		const { l, now } = list('1');
		await l.load();
		await expect(l.remove('2', { password: 'pw' })).resolves.toBe('failed');
		const v = l.view();
		expect(v.rows.find((r) => r.id === '2')?.state).toBe('active');
		expect(v.said).toMatch(/Too many attempts/);
		expect(l.holdFor()).toBeGreaterThan(0);
		now.t += 600;
		expect(l.locked()).toBe(true);
	});

	it('names a missing step up, so the page asks again', async () => {
		const s = server([device('1'), device('2')]);
		s.gate.status = 403;
		vi.stubGlobal('fetch', async (_u: string, init?: RequestInit) =>
			init?.method === 'DELETE'
				? new Response(JSON.stringify({ error: { code: 'step_up_required', message: 'x' } }), {
						status: 403
					})
				: new Response(JSON.stringify([device('1'), device('2')]), { status: 200 })
		);
		const { l } = list('1');
		await l.load();
		await l.remove('2', { password: null });
		expect(l.view().said).toBe('Your confirmation has run out. Confirm again to go on.');
	});
});

describe('rows that hold still', () => {
	it('gives a removed row the same three lines as an active one, and a pending one too', async () => {
		server([device('1'), device('2', { state: 'pending', expires_at_ms: null })]);
		const { l } = list('1');
		await l.load();
		for (const r of l.view().rows) {
			expect(r.stateWords).not.toBe('');
			expect(r.added).not.toBe('');
			expect(r.confirmed).not.toBe('');
		}
		await l.remove('1', { password: null });
		for (const r of l.view().rows) expect(r.confirmed).not.toBe('');
	});
});

describe('the confirmation before a removal', () => {
	it('a tap on Remove asks and sends nothing, for this browser and for another device', async () => {
		const s = server([device('1'), device('2')]);
		const { l } = list('1');
		await l.load();
		for (const id of ['1', '2']) {
			const row = l.view().rows.find((r) => r.id === id)!;
			expect(askToRemove(l, row)).toBe(row);
		}
		expect(s.calls.filter((c) => c.method !== 'GET')).toEqual([]);
	});

	it('removes only when the confirmation is confirmed', async () => {
		const s = server([device('1'), device('2')]);
		const { l } = list('1');
		await l.load();
		await l.remove('2', { password: 'pw' });
		expect(s.calls.filter((c) => c.method === 'DELETE')).toHaveLength(1);
	});

	it('opens no confirmation on a tap within 500 ms after a removal settles', async () => {
		server([device('1'), device('2'), device('3')]);
		const { l, now } = list('1');
		await l.load();
		await l.remove('2', { password: 'pw' });
		const row = l.view().rows.find((r) => r.id === '3')!;
		now.t += 100;
		expect(askToRemove(l, row)).toBeNull();
		now.t += 500;
		expect(askToRemove(l, row)).toBe(row);
	});
});
