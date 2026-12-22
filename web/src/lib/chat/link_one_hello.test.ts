// DESIGN 4.10.9: A sends at most one hello for
// each code the new device showed. A malicious server could otherwise serve B a hello, keep B's
// code as it is and withhold the reveal from A unless the digits would match, and each rescan of the
// same code would be a fresh chance. A remembers the commitments it said hello for (page memory and
// a hash in sessionStorage, never the code) and says one sentence when the same code comes again.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ALICE, closeWorlds } from './chat-world.ts';
import { registerDevice } from './device.ts';
import { LinkError, createLinkOffer, inspectLinkCode, sayHello } from './history.ts';
import { linkWorld } from './link-fakes.ts';
import { toBase64 } from './mls.ts';
import { openStore } from './store.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
	vi.resetModules();
});

// A tab's sessionStorage: it survives a reload of the page, and the test sees what is in it.
function stubSession(): Map<string, string> {
	const kept = new Map<string, string>();
	vi.stubGlobal('sessionStorage', {
		getItem: (k: string) => kept.get(k) ?? null,
		setItem: (k: string, v: string) => void kept.set(k, String(v)),
		removeItem: (k: string) => void kept.delete(k)
	});
	return kept;
}

async function setup() {
	const w = await linkWorld();
	const io = { userId: ALICE, module: w.module, origin: w.origin, sleep: async () => {} };
	const b = await w.onB(async () => {
		const store = await openStore(ALICE);
		const device = await registerDevice(store, { ...io, name: 'Phone B' });
		return { store, device, offer: await createLinkOffer(store, io) };
	});
	const target = () => inspectLinkCode(w.chat, b.offer.code, io);
	const hellos = () =>
		w.link.seen.filter((r) => r.method === 'PUT' && r.url.endsWith('/link-hello')).length;
	return { w, io, b, target, hellos };
}

const SENTENCE =
	'A comparison was already started for this code, and a code is used for one comparison only. Ask the other device to show a new code. If it still shows the same one, reload that page.';

describe('one hello for each code', { timeout: 60_000 }, () => {
	it('refuses the same code a second time, with one sentence and nothing on the wire', async () => {
		stubSession();
		const t = await setup();
		await sayHello(t.w.chat, await t.target(), t.io);
		expect(t.hellos()).toBe(1);
		// The same target again, and the same code scanned again (a new target made from it).
		for (const next of [await t.target(), await t.target()]) {
			const e = await sayHello(t.w.chat, next, t.io).catch((x: unknown) => x);
			expect(e).toBeInstanceOf(LinkError);
			expect((e as LinkError).kind).toBe('same_code');
			expect((e as LinkError).message).toBe(SENTENCE);
		}
		expect(t.hellos()).toBe(1);
	});

	it('allows the next code, and each code once', async () => {
		stubSession();
		const t = await setup();
		await sayHello(t.w.chat, await t.target(), t.io);
		// B made a new code: the hello for it is the first for that code.
		t.b.offer = await t.w.onB(async () => createLinkOffer(t.b.store, t.io));
		await sayHello(t.w.chat, await t.target(), t.io);
		expect(t.hellos()).toBe(2);
		const e = await sayHello(t.w.chat, await t.target(), t.io).catch((x: unknown) => x);
		expect((e as LinkError).kind).toBe('same_code');
	});

	it('remembers across a reload of the page, and keeps a hash, never the code', async () => {
		const kept = stubSession();
		const t = await setup();
		const target = await t.target();
		await sayHello(t.w.chat, target, t.io);
		const stored = [...kept.values()].join('\n');
		expect(stored.length).toBeGreaterThan(0);
		// Neither the commitment nor the code, in any spelling the page could have written.
		expect(stored).not.toContain(toBase64(target.commitment));
		expect(stored).not.toContain(Buffer.from(target.commitment).toString('hex'));
		expect(stored).not.toContain(t.b.offer.code);
		// A reload: the module loads again with an empty memory, the tab's storage stays.
		vi.resetModules();
		const fresh = await import('./history.ts');
		const again = await fresh.inspectLinkCode(t.w.chat, t.b.offer.code, t.io);
		const e = await fresh.sayHello(t.w.chat, again, t.io).catch((x: unknown) => x);
		expect((e as { kind: string }).kind).toBe('same_code');
		expect(t.hellos()).toBe(1);
	});

	it('does not count a hello the server refused, and counts one whose answer was lost', async () => {
		stubSession();
		const t = await setup();
		// Too many hellos: the server stored nothing, so the same code may be tried again.
		t.w.link.helloCounts.set(t.b.device.deviceId, 5);
		const refused = await sayHello(t.w.chat, await t.target(), t.io).catch((x: unknown) => x);
		expect((refused as LinkError).kind).toBe('too_many');
		t.w.link.helloCounts.set(t.b.device.deviceId, 0);
		// The request may have been applied and its answer lost: the code counts as used.
		t.w.link.before = (method, path) => {
			if (method === 'PUT' && path.endsWith('/link-hello')) throw new TypeError('offline');
		};
		await sayHello(t.w.chat, await t.target(), t.io).catch(() => null);
		t.w.link.before = null;
		const e = await sayHello(t.w.chat, await t.target(), t.io).catch((x: unknown) => x);
		expect((e as LinkError).kind).toBe('same_code');
	});
});
