// What a send checks and encrypts under (DECISIONS Revision 69). The checks
// of the record (rejoin, warning, closed) and the encrypt happen under one lock, so a send that
// waits for another tab's refusal sees it and does not encrypt. A stored ciphertext carries the
// epoch it was made at, and a retry or a resend makes it again when the record's epoch is above it:
// a device removed by the commit in between could read the old one. The server answers a repeated
// client_msg_id with the first result (crates/sn-chat/src/messaging.rs, "A message accepted
// before"), so a second ciphertext under the same id never shows twice.
//
// These tests run on the fake sn-mls module (chat-fakes.ts) and a first come first served stub of
// Web Locks (tab-fakes.ts).
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Envelope } from '#lib/api/types.ts';
import { chatWorld, closeWorlds, type World } from './chat-world.ts';
import { noLocks, openTab, stubLocks, tabStore } from './tab-fakes.ts';
import { ChatError } from './warnings.ts';

afterEach(async () => {
	await closeWorlds();
	vi.unstubAllGlobals();
});

async function receiver(options: Parameters<typeof chatWorld>[0] = {}) {
	const w = await chatWorld(options);
	const id = w.hub.peerStartsDirect(w.bob);
	await w.chat.sync();
	await w.chat.accept(id);
	return { w, id };
}

const commit = (w: World, id: string) => w.bob.commit(id, (c, g) => c.self_update(g));

// Tab B is stopped inside its refusal of the conversation, holding the lock if there is one; tab A
// sends meanwhile. Returns what A's send came to and how many messages it posted.
async function sendDuringRefusal(locks: boolean) {
	if (locks) stubLocks();
	else noLocks();
	const { w, id } = await receiver();
	// A commit the device cannot process: the tab that reads it refuses the conversation.
	commit(w, id);
	w.hub.tamperEnvelope = (e: Envelope) =>
		e.content_type === 'commit' ? { ...e, mls_message: btoa('not a commit!!') } : e;
	let open!: () => void;
	const gate = new Promise<void>((r) => (open = r));
	let held = false;
	const other = await openTab(
		w,
		tabStore(w.store, {
			onWrite: async (name) => {
				if (name.startsWith('conv:') && !held) {
					held = true;
					await gate;
				}
			}
		})
	);
	const reading = other.catchUp(id);
	reading.catch(() => {});
	await vi.waitFor(() => expect(held).toBe(true));
	const posts = w.hub.count('POST', /\/messages$/);
	const outcome = w.chat.send(id, 'sent while the other tab refuses').then(
		(o) => o,
		(e: unknown) => e
	);
	// The send has read its entry and is waiting for the lock the other tab holds, if any.
	if (locks) await new Promise((r) => setTimeout(r, 100));
	// With no lock to wait for, the send runs on and posts while the other tab is still held.
	else await vi.waitFor(() => expect(w.hub.count('POST', /\/messages$/)).toBeGreaterThan(posts));
	open();
	await reading;
	const result = await outcome;
	return { result, posted: w.hub.count('POST', /\/messages$/) - posts };
}

describe('a send that waits for another tab', { timeout: 60_000 }, () => {
	it('sees the refusal that tab makes and encrypts and posts nothing', async () => {
		const { result, posted } = await sendDuringRefusal(true);
		expect(posted).toBe(0);
		expect(result).toBeInstanceOf(ChatError);
		// The other tab has set the warning that stops sending; its request to rejoin may still be on its way.
		expect(['warning', 'rejoining']).toContain((result as ChatError).kind);
	});

	// What the lock adds. The versioned writes keep the MLS state and the log whole without it
	// (two_tabs.test.ts passes either way), but nothing makes a send wait for another tab's
	// refusal: where the browser has no Web Locks the send goes through the window. This pins that
	// limit, so it is not mistaken for something the versioned writes cover.
	it('goes through the window where the browser has no Web Locks', async () => {
		const { result, posted } = await sendDuringRefusal(false);
		expect(result).toMatchObject({ state: 'sent' });
		expect(posted).toBe(1);
	});
});

describe('a stored ciphertext', { timeout: 60_000 }, () => {
	it('is made again when the epoch moved before the resend, and the message shows once', async () => {
		const { w, id } = await receiver({ retryMs: [] });
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 1, mode: 'lose' });
		const first = await w.chat.send(id, 'a message that was not sure to arrive');
		expect(first.state).toBe('unknown');
		const rec = await w.chat.rec(id);
		const entry = rec.outbox[0];
		const madeAt = w.hub.conv(id).epoch;
		expect(entry.ct).not.toBeNull();
		// A commit moves the group on before the resend.
		commit(w, id);
		await w.chat.catchUp(id);
		expect(w.hub.conv(id).epoch).toBe(madeAt + 1);
		const again = await w.chat.resend(id, entry.id);
		expect(again.state).toBe('sent');
		const sent = w.hub.conv(id).messages.filter((m) => m.seq === (again as { seq: number }).seq);
		expect(sent).toHaveLength(1);
		// What reached the server was made at the new epoch.
		expect(sent[0].epoch).toBe(madeAt + 1);
		const shown = (await w.chat.readLog(id, 50)).entries.map((e) => e.text);
		expect(shown.filter((t) => t === 'a message that was not sure to arrive')).toHaveLength(1);
	});

	it('is kept when the epoch did not move: a retry sends the same bytes', async () => {
		const { w, id } = await receiver({ retryMs: [] });
		w.hub.faults.push({ match: /POST \/conversations\/\d+\/messages/, times: 1, mode: 'lose' });
		await w.chat.send(id, 'same bytes');
		const entry = (await w.chat.rec(id)).outbox[0];
		const ct = entry.ct;
		await w.chat.resend(id, entry.id);
		const posts = w.hub.requests.filter((r) => r.method === 'POST' && /\/messages$/.test(r.path));
		const sentCt = posts.map((p) => (p.body as { mls_message: string }).mls_message);
		expect(sentCt).toHaveLength(2);
		expect(sentCt[1]).toBe(ct);
	});
});
