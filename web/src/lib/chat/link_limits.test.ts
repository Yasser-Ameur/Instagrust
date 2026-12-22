// DESIGN 4.10.9, Revision 77: the two hello
// limits are told apart. The account's hour says only to wait, with the minutes, and that removing
// the new device will not help (it cannot, and each removal would cost a chat key change); the
// device's own limit keeps its way out and says what that way costs. A hello that is refused for a
// limit also clears the row the same device left, so the new device does not show digits that
// nobody can use.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { Chat } from './conversations.ts';
import { registerDevice } from './device.ts';
import {
	LinkError,
	createLinkOffer,
	inspectLinkCode,
	receiveLink,
	sayHello,
	waitSentence
} from './history.ts';
import { linkWorld } from './link-fakes.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function setup() {
	const w = await linkWorld();
	const io = {
		userId: ALICE,
		module: w.module,
		origin: w.origin,
		sleep: async () => {},
		now: () => 1_800_000_000_000
	};
	const b = await w.onB(async () => {
		const store = await openStore(ALICE);
		const device = await registerDevice(store, { ...io, name: 'Phone B' });
		return { store, device, offer: await createLinkOffer(store, io) };
	});
	const look = () =>
		w.onB(async () => {
			const chat = await Chat.open({
				userId: ALICE,
				store: b.store,
				module: w.module,
				sleep: async () => {}
			});
			try {
				return await receiveLink(b.store, chat, b.offer, io);
			} finally {
				await chat.close();
			}
		});
	return { w, io, b, look };
}

describe('the account limit of hellos', { timeout: 60_000 }, () => {
	it('says to wait, for how many minutes, that nothing was sent and that removal does not help', async () => {
		const t = await setup();
		t.w.link.accountWaitS = 780;
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		const e = await sayHello(t.w.chat, target, t.io).catch((x: unknown) => x);
		expect(e).toBeInstanceOf(LinkError);
		expect((e as LinkError).kind).toBe('too_many_account');
		expect((e as LinkError).retryAfterS).toBe(780);
		const text = (e as LinkError).message;
		expect(text).toContain('13 minutes');
		expect(text).toContain('Nothing was sent');
		expect(text).toContain('Removing the new device will not help');
		// The way out of the other limit is not offered here.
		expect(text).not.toContain('sign in on it again');
	});

	it('rounds the wait up to whole minutes and never says zero', () => {
		expect(waitSentence(1)).toContain('1 minute.');
		expect(waitSentence(60)).toContain('1 minute.');
		expect(waitSentence(61)).toContain('2 minutes.');
		expect(waitSentence(3600)).toContain('60 minutes.');
		expect(waitSentence(0)).toContain('1 minute.');
	});

	it('says "at most", because a hello given back can end the wait sooner', () => {
		// Choosing another code for a different new device gives a hello back to the account, so the
		// server may accept again before the time it named has gone.
		const text = waitSentence(780);
		expect(text).toContain('for at most 13 minutes');
		expect(text).not.toContain('about');
	});

	it('keeps the way out of the device limit and says that removal changes the chat key', async () => {
		const t = await setup();
		t.w.link.helloCounts.set(t.b.device.deviceId, 5);
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		const e = await sayHello(t.w.chat, target, t.io).catch((x: unknown) => x);
		expect((e as LinkError).kind).toBe('too_many');
		expect((e as LinkError).retryAfterS).toBeNull();
		expect((e as LinkError).message).toContain('remove the new device');
		expect((e as LinkError).message).toMatch(/chat key/);
	});
});

describe('a refused hello and the digits on the new device', { timeout: 60_000 }, () => {
	async function refusedSecondTab(setLimit: (t: Awaited<ReturnType<typeof setup>>) => void) {
		const t = await setup();
		const target = await inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		await sayHello(t.w.chat, target, t.io);
		await t.look();
		expect(t.b.offer.digits).toMatch(/^\d{3} \d{3}$/);
		// A second window of A, a page of its own that does not know the code was used.
		vi.resetModules();
		const second = await import('./history.ts');
		setLimit(t);
		const e = await second.sayHello(t.w.chat, target, t.io).catch((x: unknown) => x);
		return { t, e };
	}

	it('clears the row at the account limit, so B stops and shows the stopped sentence', async () => {
		const { t, e } = await refusedSecondTab((x) => (x.w.link.accountWaitS = 600));
		expect((e as LinkError).kind).toBe('too_many_account');
		expect(t.w.link.hellos.has(t.b.device.deviceId)).toBe(false);
		const stopped = await t.look().catch((x: unknown) => x);
		expect((stopped as LinkError).kind).toBe('stopped');
		expect(t.b.offer.digits).toBeNull();
	});

	it('clears the row at the device limit too', async () => {
		const { t, e } = await refusedSecondTab((x) =>
			x.w.link.helloCounts.set(x.b.device.deviceId, 5)
		);
		expect((e as LinkError).kind).toBe('too_many');
		expect(t.w.link.hellos.has(t.b.device.deviceId)).toBe(false);
		const stopped = await t.look().catch((x: unknown) => x);
		expect((stopped as LinkError).kind).toBe('stopped');
	});
});
