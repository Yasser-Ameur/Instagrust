// The two answers the real server gives for a user who cannot be messaged, told apart.
//
// A claim of key packages answers one 404 `no such user` for every target it will not serve
// (CLAIM_GATE_SQL): unknown, blocked, a minor, one a sender younger than a day does not follow
// both ways, and a user with no listed device. What differs is the directory read just before:
// it answers 200 for a user who has an identity, with `devices: []` when none is listed. So a
// directory with no device is the no device sentence, and a directory that lists devices followed
// by a refused claim is the refusal sentence. A claim that answers 200 with no package at all
// (every listed device out of packages) is the no device sentence too.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, chatWorld, closeWorlds } from './chat-world.ts';
import { chatSentence } from './warnings.ts';
import { WORDS } from './words.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

const fail = (w: Awaited<ReturnType<typeof chatWorld>>) =>
	w.chat.start([BOB], { [BOB]: 'Bob' }).catch((e: unknown) => e);

describe('a user who cannot be messaged', () => {
	it('is told "no device" when the directory lists none, whatever the sender is', async () => {
		const w = await chatWorld();
		w.bob.devices = [];
		const failure = await fail(w);
		expect(failure).toMatchObject({ kind: 'no_devices', users: [BOB] });
		expect(chatSentence(failure)).toBe(WORDS.noDevice);
		// The directory answered 200 with an empty list, the claim was never needed.
		expect(w.hub.count('GET', new RegExp(`/users/${BOB}/devices$`))).toBeGreaterThan(0);
		expect(w.hub.convs.size).toBe(0);
	});

	it('is told "cannot message" when the directory lists devices and the claim is refused', async () => {
		const w = await chatWorld();
		w.hub.denied.add(BOB);
		const failure = await fail(w);
		expect(failure).toMatchObject({ kind: 'denied', users: [BOB] });
		expect(chatSentence(failure)).toBe(WORDS.cannotMessage);
	});

	it('is told "no device" when the claim answers with no package at all', async () => {
		const w = await chatWorld();
		w.hub.emptyClaims.add(BOB);
		const failure = await fail(w);
		expect(failure).toMatchObject({ kind: 'no_devices', users: [BOB] });
		expect(chatSentence(failure)).toBe(WORDS.noDevice);
		expect(chatSentence(failure)).not.toBe(WORDS.cannotMessage);
	});

	it('is told "no device" for a user with a device list of none even after the claim 404s', async () => {
		const w = await chatWorld();
		w.bob.devices = [];
		w.hub.denied.add(BOB);
		expect(chatSentence(await fail(w))).toBe(WORDS.noDevice);
	});
});
