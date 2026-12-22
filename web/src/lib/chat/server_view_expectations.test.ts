// What the device tells `join` and `process` comes from the server's view, never from the Welcome
// or the commit (DECISIONS Revision 54, the duties of the web track), and the directories are
// fetched first. `welcomeExpectations` is the one place the server's words are read.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds, ALICE } from './chat-world.ts';
import { welcomeExpectations } from './conversations.ts';
import { chatFakeModule } from './chat-fakes.ts';
import type { ChatModule } from './mls.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

type Call = { name: string; args: unknown[] };

// The fake module with every join and process call recorded.
function spied(): { module: () => Promise<ChatModule>; calls: Call[] } {
	const base = chatFakeModule();
	const calls: Call[] = [];
	const wrap = (client: ReturnType<ChatModule['MlsClient']['load']>) =>
		new Proxy(client, {
			get(target, prop, receiver) {
				const v = Reflect.get(target, prop, receiver);
				if (prop === 'join' || prop === 'process')
					return (...args: unknown[]) => {
						calls.push({ name: String(prop), args });
						return (v as (...a: unknown[]) => unknown).apply(target, args);
					};
				return typeof v === 'function' ? v.bind(target) : v;
			}
		});
	const mod: ChatModule = {
		...base,
		MlsClient: {
			create: (k, u, d) => wrap(base.MlsClient.create(k, u, d)),
			load: (s) => wrap(base.MlsClient.load(s))
		}
	};
	return { module: async () => mod, calls };
}

describe('the server view, not the welcome, sets what join expects', { timeout: 40_000 }, () => {
	it('reads group id, epoch, devices and added devices from the listed row', () => {
		const row = {
			group_id: 'GGG=',
			epoch: 3,
			commit_seq: 4,
			roster: ['10', '20', '21', '30'],
			added: ['20', '21']
		} as never;
		expect(welcomeExpectations(row)).toEqual({
			groupId: 'GGG=',
			epoch: 3,
			devices: ['10', '20', '21', '30'],
			added: ['20', '21']
		});
	});

	it('fetches the row and every roster directory before it joins, and passes the row to join', async () => {
		const w = await chatWorld();
		const spy = spied();
		await w.chat.close();
		const { Chat } = await import('./conversations.ts');
		const chat = await Chat.open({
			userId: ALICE,
			store: w.store,
			module: spy.module,
			now: () => w.clock.t
		});
		const id = w.hub.peerStartsDirect(w.bob);
		w.hub.requests.length = 0;
		await chat.sync();
		const order = w.hub.requests.map((r) => `${r.method} ${r.path.split('?')[0]}`);
		const join = order.findIndex((p) => p.startsWith('DELETE /devices/'));
		expect(order.findIndex((p) => p.endsWith('/welcomes'))).toBeLessThan(join);
		expect(order.indexOf(`GET /users/${BOB}/devices`)).toBeLessThan(join);
		const call = spy.calls.find((c) => c.name === 'join')!;
		const conv = w.hub.conv(id);
		expect(call.args[1]).toBe(conv.group_id);
		expect(call.args[2]).toBe(String(conv.epoch));
		expect(JSON.parse(call.args[3] as string).sort()).toEqual(
			conv.devices.map((d) => d.device_id).sort()
		);
		expect(JSON.parse(call.args[4] as string)).toEqual([w.hub.myDevice]);
		const dirs = JSON.parse(call.args[5] as string) as { user_id: string }[];
		expect(dirs.map((d) => d.user_id).sort()).toEqual([ALICE, BOB]);
		await chat.close();
	});

	it('fetches the directory of every declared add before it processes a commit', async () => {
		const w = await chatWorld();
		const spy = spied();
		await w.chat.close();
		const { Chat } = await import('./conversations.ts');
		const chat = await Chat.open({
			userId: ALICE,
			store: w.store,
			module: spy.module,
			now: () => w.clock.t
		});
		const id = w.hub.peerStartsDirect(w.bob);
		await chat.sync();
		await chat.accept(id);
		// Bob links a device; Bob's own device commits the add (claimed for it first).
		w.bob.catchUp(id);
		w.hub.certifyPeerDevice(w.bob, '9200000000000001');
		const add = w.hub.adds.find((a) => a.device_id === '9200000000000001')!;
		add.claimed_by = w.bob.deviceId;
		add.until = Date.now() + 60_000;
		w.bob.commit(id, (c, g) =>
			c.add_devices(
				g,
				JSON.stringify([{ user_id: BOB, device_id: '9200000000000001', key_package: 'kp' }]),
				JSON.stringify(w.hub.allDirectories()),
				JSON.stringify(w.hub.allPins()),
				BigInt(Date.now())
			)
		);
		w.hub.requests.length = 0;
		spy.calls.length = 0;
		await chat.catchUp(id);
		const call = spy.calls.find(
			(c) => c.name === 'process' && JSON.parse(c.args[1] as string).length
		)!;
		expect(JSON.parse(call.args[1] as string)).toEqual(['9200000000000001']);
		const dirs = JSON.parse(call.args[3] as string) as {
			user_id: string;
			devices: { id: string }[];
		}[];
		expect(dirs.find((d) => d.user_id === BOB)!.devices.map((d) => d.id)).toContain(
			'9200000000000001'
		);
		const paths = w.hub.requests.map((r) => r.path.split('?')[0]);
		expect(paths.indexOf(`/users/${BOB}/devices`)).toBeGreaterThan(-1);
		await chat.close();
	});

	it('refuses a Welcome whose roster is not the server roster, warns, and asks to rejoin', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		// The server's row names a device the Welcome never held.
		w.hub.tamper = (row) => {
			(row.roster as unknown[]).push('9299999999999999');
		};
		await w.chat.sync();
		const rec = await w.chat.rec(id);
		expect(rec.groupId).toBeNull();
		expect(rec.warning).toMatchObject({ kind: 'refused', acked: false });
		expect(rec.rejoin).toBe('requested');
		expect(w.hub.count('POST', /\/rejoin$/)).toBe(1);
		expect(w.hub.welcomes).toHaveLength(0);
	});

	it('refuses a row without the four fields, and asks to rejoin', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		w.hub.tamper = (row) => {
			delete row.roster;
		};
		await w.chat.sync();
		const rec = await w.chat.rec(id);
		expect(rec.groupId).toBeNull();
		expect(rec.warning).toMatchObject({ kind: 'refused' });
		expect(w.hub.count('POST', /\/rejoin$/)).toBe(1);
	});
});
