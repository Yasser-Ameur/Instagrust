// A group name travels as an MLS application message and nowhere else (DESIGN 4.10.11): the
// server stores none, sees none and is told none. These tests run the chat library against the
// fake hub: naming at creation, renaming by any member, a line for each rename, the name sent
// once again after an add so a new member learns it, and the order the server gives each message
// deciding what two close renames leave behind.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BOB, CARA, ALICE, chatWorld, closeWorlds, type World } from './chat-world.ts';
import { ChatError } from './warnings.ts';
import { unwire } from './chat-fakes.ts';

const DAVE = '7310000000000004';
const NAME = 'Weekend in Zermatt';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

type Plain = Record<string, unknown>;

// What the hub holds for a conversation, read as the plaintexts the fake module wraps (the real
// module encrypts them; only a member's device could read these).
function plains(w: World, id: string): { seq: number; body: Plain }[] {
	return w.hub
		.conv(id)
		.messages.filter((e) => e.content_type === 'application')
		.map((e) => ({
			seq: e.seq,
			body: JSON.parse(
				Buffer.from(String(unwire(e.mls_message).pt), 'base64').toString('utf8')
			) as Plain
		}));
}
const ofType = (w: World, id: string, type: string) =>
	plains(w, id).filter((p) => p.body.type === type);

async function group(name?: string) {
	const w = await chatWorld();
	w.hub.addPeer(CARA, 'Cara');
	w.hub.addPeer(DAVE, 'Dave');
	const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' }, name);
	const conv = w.hub.conv(id);
	for (const u of [BOB, CARA]) conv.members.set(u, 'accepted');
	return { w, id, conv };
}

// A group Bob made, with this user in it and the name Bob gave it already known to Bob alone.
async function bobsGroup() {
	const w = await chatWorld();
	w.hub.addPeer(CARA, 'Cara');
	const id = w.hub.peerStartsDirect(w.bob);
	const conv = w.hub.conv(id);
	conv.is_direct = false;
	conv.admin = BOB;
	conv.members.set(CARA, 'accepted');
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id, conv };
}

const rename = (name: string | null, id = 'a'.repeat(32)) => ({
	v: 1,
	type: 'group.rename',
	id,
	ts: Date.now(),
	name
});
const sync = (name: string, at: number, by = BOB) => ({
	v: 1,
	type: 'group.name',
	id: Math.random().toString(16).slice(2).padEnd(32, '0').slice(0, 32),
	ts: Date.now(),
	name,
	at,
	by
});

describe('naming and renaming', { timeout: 60_000 }, () => {
	it('names a group at creation, in one message the server cannot read, shown as a line', async () => {
		const { w, id } = await group(NAME);
		const rec = await w.chat.rec(id);
		expect(rec.name).toBe(NAME);
		expect(rec.nameBy).toBe(ALICE);
		const sent = ofType(w, id, 'group.rename');
		expect(sent).toHaveLength(1);
		expect(sent[0].body.name).toBe(NAME);
		expect(rec.nameAt).toBe(sent[0].seq);
		const { entries } = await w.chat.readLog(id, 50);
		expect(entries.filter((e) => e.kind === 'rename')).toMatchObject([
			{ own: true, text: NAME, user: ALICE }
		]);
		expect(rec.outbox).toEqual([]);
		const [item] = await w.chat.list();
		expect(item.groupName).toBe(NAME);
	});

	it('makes no group at all for a name that breaks the rules', async () => {
		const w = await chatWorld();
		w.hub.addPeer(CARA, 'Cara');
		const bad = await w.chat
			.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' }, 'x'.repeat(65))
			.catch((e: unknown) => e);
		expect(bad).toBeInstanceOf(ChatError);
		expect((bad as ChatError).kind).toBe('bad_name');
		expect((bad as ChatError).reasons).toEqual(['long']);
		expect(await w.chat.list()).toEqual([]);
	});

	it('trims a name, and an empty one makes a group with no name and no message', async () => {
		const { w, id } = await group('   ');
		expect((await w.chat.rec(id)).name).toBeNull();
		expect(ofType(w, id, 'group.rename')).toHaveLength(0);
		await w.chat.rename(id, '  Plans  ');
		expect((await w.chat.rec(id)).name).toBe('Plans');
	});

	it('lets a member rename it, and an empty name takes the name away', async () => {
		const { w, id } = await group(NAME);
		await expect(w.chat.rename(id, 'Hike')).resolves.toMatchObject({ state: 'sent' });
		expect((await w.chat.rec(id)).name).toBe('Hike');
		await w.chat.rename(id, '');
		const rec = await w.chat.rec(id);
		expect(rec.name).toBeNull();
		expect((await w.chat.list())[0].groupName).toBeNull();
		const lines = (await w.chat.readLog(id, 50)).entries.filter((e) => e.kind === 'rename');
		expect(lines.map((l) => l.text)).toEqual([NAME, 'Hike', '']);
	});

	it('refuses a bad name before anything is encrypted, and a rename of a direct chat', async () => {
		const { w, id } = await group(NAME);
		const before = plains(w, id).length;
		for (const [raw, reason] of [
			['a\nb', 'control'],
			['y'.repeat(65), 'long'],
			['\u200b', 'invisible']
		] as const) {
			const e = await w.chat.rename(id, raw).catch((x: unknown) => x);
			expect(e).toMatchObject({ kind: 'bad_name', reasons: [reason] });
		}
		expect(plains(w, id)).toHaveLength(before);
		const direct = await chatWorld();
		const did = direct.hub.peerStartsDirect(direct.bob);
		await direct.chat.sync();
		await direct.chat.accept(did);
		await expect(direct.chat.rename(did, 'Nope')).rejects.toMatchObject({ kind: 'denied' });
	});
});

describe('a name chosen before the encryption note is read', { timeout: 60_000 }, () => {
	it('waits in the outbox, shows nothing as pending, and goes out when the note is read', async () => {
		const w = await chatWorld({ ack: false });
		w.hub.addPeer(CARA, 'Cara');
		const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' }, NAME);
		let rec = await w.chat.rec(id);
		expect(rec.name).toBeNull();
		expect(rec.outbox).toHaveLength(1);
		expect(rec.outbox[0].control).toEqual({ kind: 'rename', name: NAME });
		expect(ofType(w, id, 'group.rename')).toHaveLength(0);
		// A sync of the chat does not send it either: the note still stands.
		await w.chat.sync();
		expect(ofType(w, id, 'group.rename')).toHaveLength(0);
		await w.chat.acknowledgeStatement();
		rec = await w.chat.rec(id);
		expect(rec.name).toBe(NAME);
		expect(rec.outbox).toEqual([]);
		expect(ofType(w, id, 'group.rename')).toHaveLength(1);
	});
});

describe('what a name does not touch', { timeout: 60_000 }, () => {
	it('never appears in a URL or in any request body but the sealed message', async () => {
		const w = await chatWorld();
		w.hub.addPeer(CARA, 'Cara');
		const seen: string[] = [];
		const inner = globalThis.fetch;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			const body = init?.body ? JSON.parse(String(init.body)) : null;
			if (body && typeof body === 'object') delete body.mls_message;
			seen.push(`${init?.method ?? 'GET'} ${input} ${JSON.stringify(body)}`);
			return inner(input, init);
		});
		const { id } = await w.chat.start([BOB, CARA], { [BOB]: 'Bob', [CARA]: 'Cara' }, NAME);
		await w.chat.rename(id, 'Another name');
		await w.chat.list();
		expect(seen.length).toBeGreaterThan(3);
		expect(seen.join('\n')).not.toContain('Zermatt');
		expect(seen.join('\n')).not.toContain('Another');
		expect(JSON.stringify(w.hub.conv(id).members)).not.toContain('Zermatt');
	});
});

describe('a name received', { timeout: 60_000 }, () => {
	it('is kept from a member, shown as that member naming the group', async () => {
		const { w, id } = await bobsGroup();
		w.bob.sendPlain(id, rename(NAME));
		await w.chat.catchUp(id);
		const rec = await w.chat.rec(id);
		expect(rec.name).toBe(NAME);
		expect(rec.nameBy).toBe(BOB);
		const line = (await w.chat.readLog(id, 50)).entries.find((e) => e.kind === 'rename');
		expect(line).toMatchObject({ user: BOB, own: false, text: NAME });
		expect(line!.ts).toBeGreaterThan(0);
	});

	it('is ignored when it breaks the rules, and shown as a message this app cannot read', async () => {
		const { w, id } = await bobsGroup();
		for (const [i, bad] of ['x'.repeat(65), 'a\nb', 7, { a: 1 }].entries())
			w.bob.sendPlain(id, rename(bad as never, String(i).repeat(32)));
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).name).toBeNull();
		const kinds = (await w.chat.readLog(id, 50)).entries.map((e) => e.kind);
		expect(kinds.filter((k) => k === 'unsupported')).toHaveLength(4);
	});

	it('strips bidi characters a sender left in', async () => {
		const { w, id } = await bobsGroup();
		w.bob.sendPlain(id, rename('\u202eEvil\u202c'));
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).name).toBe('Evil');
	});

	it('is not kept for a direct conversation', async () => {
		const w = await chatWorld();
		const id = w.hub.peerStartsDirect(w.bob);
		await w.chat.sync();
		await w.chat.accept(id);
		w.bob.sendPlain(id, rename('Sneaky'));
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).name).toBeNull();
	});
});

describe('two renames close together', { timeout: 60_000 }, () => {
	it('leave the name of the one the server ordered last, on every device', async () => {
		const { w, id } = await bobsGroup();
		// Bob's rename gets its place first, this device's second, before this device has read Bob's.
		w.bob.sendPlain(id, rename('Bob wins'));
		await w.chat.rename(id, 'Alice wins');
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).name).toBe('Alice wins');
		// The other way round: this device's rename is read first and Bob's, ordered after it, wins.
		await w.chat.rename(id, 'Alice again');
		w.bob.sendPlain(id, rename('Bob again'));
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).name).toBe('Bob again');
	});
});

describe('a member who joins later', { timeout: 60_000 }, () => {
	it('is told the name once after the add commit, and no line is made of it', async () => {
		const { w, id, conv } = await group(NAME);
		await w.chat.addMembers(id, [DAVE]);
		const commitSeq = conv.messages.find(
			(e) => e.content_type === 'commit' && e.seq > 2 && e.declared?.adds.length
		)!.seq;
		const after = ofType(w, id, 'group.name').filter((p) => p.seq > commitSeq);
		expect(after).toHaveLength(1);
		expect(after[0].body).toMatchObject({ name: NAME, by: ALICE });
		expect(after[0].body.at).toBe((await w.chat.rec(id)).nameAt);
		const entries = (await w.chat.readLog(id, 50)).entries;
		expect(entries.filter((e) => e.kind === 'rename')).toHaveLength(1);
		// Reading again, or a second sync of the chat, sends nothing more.
		await w.chat.sync();
		await w.chat.catchUp(id);
		expect(ofType(w, id, 'group.name')).toHaveLength(1);
		expect((await w.chat.rec(id)).outbox).toEqual([]);
	});

	it('is told nothing when the group has no name', async () => {
		const { w, id } = await group();
		await w.chat.addMembers(id, [DAVE]);
		expect(ofType(w, id, 'group.name')).toHaveLength(0);
	});

	it('is told the name changed after an add, not the one the adder had before', async () => {
		const { w, id } = await group(NAME);
		await w.chat.rename(id, 'Newer');
		await w.chat.addMembers(id, [DAVE]);
		expect(ofType(w, id, 'group.name')[0].body.name).toBe('Newer');
	});

	it('learns it from the adder here, without a line, and from nobody else twice', async () => {
		const { w, id } = await bobsGroup();
		w.bob.sendPlain(id, sync(NAME, 3));
		await w.chat.catchUp(id);
		let rec = await w.chat.rec(id);
		expect(rec.name).toBe(NAME);
		expect(rec.nameAt).toBe(3);
		expect(rec.nameBy).toBe(BOB);
		expect((await w.chat.readLog(id, 50)).entries.filter((e) => e.kind === 'rename')).toEqual([]);
		// The same name again, and an older one, change nothing.
		w.bob.sendPlain(id, sync(NAME, 3));
		w.bob.sendPlain(id, sync('Older', 2));
		await w.chat.catchUp(id);
		rec = await w.chat.rec(id);
		expect([rec.name, rec.nameAt]).toEqual([NAME, 3]);
		// A newer one replaces it.
		w.bob.sendPlain(id, sync('Newer', 9));
		await w.chat.catchUp(id);
		expect((await w.chat.rec(id)).name).toBe('Newer');
	});

	it('is brought right by the member who named the group when an adder told it a stale name', async () => {
		const { w, id } = await bobsGroup();
		await w.chat.rename(id, NAME);
		const at = (await w.chat.rec(id)).nameAt;
		w.bob.sendPlain(id, sync('Stale', at - 1));
		await w.chat.catchUp(id);
		// This device named the group, so it says its name again, once, and keeps it.
		const said = ofType(w, id, 'group.name');
		expect(said).toHaveLength(2);
		expect(said[1].body).toMatchObject({ name: NAME, at, by: ALICE });
		expect((await w.chat.rec(id)).name).toBe(NAME);
		expect((await w.chat.rec(id)).outbox).toEqual([]);
	});

	it('is left alone by a member who did not name the group', async () => {
		const { w, id } = await bobsGroup();
		w.bob.sendPlain(id, rename('By Bob'));
		await w.chat.catchUp(id);
		w.bob.sendPlain(id, sync('Stale', 1, CARA));
		await w.chat.catchUp(id);
		// Only Bob's own sync is there: this device did not name the group, so it says nothing.
		expect(ofType(w, id, 'group.name')).toHaveLength(1);
	});
});
