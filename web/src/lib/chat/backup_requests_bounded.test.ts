// Every request made while the backup lock is held ends (DESIGN 4.10.9, THREAT-MODEL T28, DECISIONS
// Revision 75): 30 seconds for an api call, 120 seconds and the stored size
// plus a margin for the blob, and a timeout is "not verified" or a failure that is tried again. A
// stop never waits on a hung tick beyond a few seconds.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { closeWorlds } from './chat-world.ts';
import { enableBackup, readBackupState, startBackupUpkeep, uploadBackup } from './backup.ts';
import { clearBackupNotice } from './backup_notice.svelte.ts';
import { forgetRotationKit } from './backup_rotation.svelte.ts';
import { rotatingWorld, wasmBuilt } from './backup-rotation-fakes.ts';

afterEach(async () => {
	vi.useRealTimers();
	await closeWorlds();
	forgetRotationKit();
	clearBackupNotice();
	vi.unstubAllGlobals();
});

const ack = { history: true, attachments: true };
const never = (): Promise<void> => new Promise(() => {});

// Nothing here counts steps of a clock or iterations of a loop, so how fast the machine is cannot
// decide a result: the work in flight runs on real turns of the event loop until the thing waited
// for has happened (with a deadline far beyond any load), and the faked clock moves once, by the
// whole bound being tested.
const turns = async (n = 20): Promise<void> => {
	for (let i = 0; i < n; i++) await new Promise((r) => setImmediate(r));
};
async function until(done: () => boolean, deadlineMs = 60_000): Promise<void> {
	const began = Date.now();
	while (!done()) {
		if (Date.now() - began > deadlineMs) throw new Error('the awaited step did not happen');
		// A faked clock moves a few milliseconds a turn, so what waits on a timer of the store can
		// run; the bound under test is a thousand times longer.
		if (vi.isFakeTimers()) await vi.advanceTimersByTimeAsync(5);
		await turns(1);
	}
	await turns();
}
async function advance(seconds: number): Promise<void> {
	await turns();
	await vi.advanceTimersByTimeAsync(seconds * 1_000);
	await turns();
}

async function holder() {
	const w = await rotatingWorld();
	await enableBackup(w.chat, { recoveryKey: w.recoveryKeyText, acknowledged: ack });
	return w;
}

describe.skipIf(!wasmBuilt)('requests under the lock end', { timeout: 120_000 }, () => {
	it('reads a copy whose download never ends as not verified, after 120 seconds', async () => {
		const w = await holder();
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
		let hung = false;
		w.link.before = (method, path) => {
			if (method !== 'GET' || !path.startsWith('/m/')) return;
			hung = true;
			return never();
		};
		const reading = readBackupState(w.chat);
		let settled = false;
		void reading.then(() => (settled = true));
		await until(() => hung);
		expect(settled).toBe(false);
		await advance(121);
		await until(() => settled);
		expect(settled).toBe(true);
		expect(await reading).toMatchObject({ kind: 'mine', unverified: true, openableAt: null });
	});

	it('reads a copy that is bigger than the stored size plus a margin as not verified', async () => {
		const w = await holder();
		const name = w.link.backup!.blob;
		w.link.blobs.set(name, new Uint8Array(200_000).fill(3));
		const prior = globalThis.fetch;
		let read = 0;
		vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
			if (String(input).startsWith('/m/')) {
				const bytes = w.link.blobs.get(name)!;
				let at = 0;
				return new Response(
					new ReadableStream({
						pull(controller) {
							const next = bytes.subarray(at, at + 16_384);
							at += next.length;
							read += next.length;
							if (next.length === 0) controller.close();
							else controller.enqueue(next);
						}
					})
				);
			}
			const answer = await prior(input, init);
			if (String(input).endsWith('/me/backup') && (init?.method ?? 'GET') === 'GET') {
				const body = (await answer.json()) as Record<string, unknown>;
				return new Response(JSON.stringify({ ...body, byte_size: 100 }), { status: 200 });
			}
			return answer;
		});
		expect(await readBackupState(w.chat)).toMatchObject({ unverified: true, openableAt: null });
		// The stream was cut at the cap: it did not read the whole blob.
		expect(read).toBeLessThan(200_000);
	});

	it('ends a tick whose api call never answers after 30 seconds, counts it, and frees the lock', async () => {
		const w = await holder();
		vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] });
		let reached = false;
		w.link.before = (method, path) => {
			if (method !== 'GET' || path !== '/me/backup') return;
			reached = true;
			return never();
		};
		const stop = startBackupUpkeep(w.chat, { every: 1e9, stopWait: 50 });
		await until(() => reached);
		expect(reached).toBe(true);
		await advance(31);
		w.link.before = null;
		const stopped = stop();
		await advance(1);
		await stopped;
		vi.useRealTimers();
		const record = JSON.parse(new TextDecoder().decode((await w.store.get('backup'))!));
		expect(record.failures).toBe(1);
		await uploadBackup(w.chat);
	});

	it('stops without waiting on a hung tick beyond the bound', async () => {
		const w = await holder();
		let reached = false;
		w.link.before = (method, path) => {
			if (method !== 'GET' || path !== '/me/backup') return;
			reached = true;
			return never();
		};
		const stop = startBackupUpkeep(w.chat, { every: 1e9, stopWait: 100 });
		await until(() => reached);
		const began = Date.now();
		await stop();
		expect(Date.now() - began).toBeLessThan(3_000);
	});
});
