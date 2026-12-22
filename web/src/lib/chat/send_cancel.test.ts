// A send that waits for the guard (a voice note or a chosen file, up to 30 s) can be cancelled
// while it waits, and does not go out after the person has left the thread (DECISIONS Revision 69,
// item W1). Before this, Cancel and Send were both disabled for the whole wait and a send that
// was still waiting went out after the screen was gone.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { ActionGuard } from '#lib/safety/guard.ts';
import { runGuarded, whenFree } from './run_guarded.ts';
import { LEAVE, scopeSend } from './send_scope.ts';
import { deliverVoice, type Recorded } from './voice.ts';

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');
const recorder = read('../components/VoiceRecorder.svelte');
const thread = read('../../routes/(app)/chat/[id]/Thread.svelte');

function clock() {
	let t = 1_000;
	return {
		now: () => t,
		sleep: async (ms: number) => {
			t += ms;
			await Promise.resolve();
		}
	};
}
const busyGuard = (c: ReturnType<typeof clock>) => {
	const guard = new ActionGuard(c.now);
	expect(guard.begin()).toBe(true);
	return guard;
};
const hooks = (log: string[]) => ({
	wait: true,
	start: () => log.push('start'),
	fail: () => log.push('fail'),
	end: () => {
		log.push('end');
	}
});
const recorded = (): Recorded => ({
	blob: new Blob(['audio'], { type: 'audio/mp4' }),
	mime: 'audio/mp4',
	durationMs: 2000
});

describe('the wait for the guard', () => {
	it('ends at once when it is cancelled before it starts', async () => {
		const c = clock();
		const stop = new AbortController();
		stop.abort();
		expect(await whenFree(busyGuard(c), 30_000, c, stop.signal)).toBe(false);
		expect(c.now()).toBe(1_000);
	});

	it('ends when it is cancelled during the wait, and the action never starts', async () => {
		const c = clock();
		const guard = busyGuard(c);
		const stop = new AbortController();
		const log: string[] = [];
		let ran = false;
		const sleep = async (ms: number) => {
			await c.sleep(ms);
			if (c.now() > 3_000) stop.abort();
		};
		const out = await runGuarded(
			guard,
			async () => void (ran = true),
			{ ...hooks(log), signal: stop.signal },
			{ now: c.now, sleep }
		);
		expect(out).toBe('failed');
		expect(ran).toBe(false);
		expect(log).toEqual([]);
		expect(c.now()).toBeLessThan(5_000);
	});

	it('hands the signal of a cancel to the send of a voice note', async () => {
		const stop = new AbortController();
		let seen: AbortSignal | undefined;
		await deliverVoice(
			recorded(),
			async (_r, signal) => {
				seen = signal;
				return 'done';
			},
			stop.signal
		);
		expect(seen).toBe(stop.signal);
	});
});

describe('the screens', () => {
	it('leave Cancel live while a voice note waits, and keep Send disabled', () => {
		const cancel = /aria-label=\{ATTACH\.cancelRecord\}([^>]*)>/.exec(recorder)![1];
		const send = /aria-label=\{ATTACH\.sendVoice\}([^>]*)>/.exec(recorder)![1];
		expect(cancel).not.toMatch(/disabled/);
		expect(send).toMatch(/disabled=\{sending\}/);
	});

	it('cancels the wait when the person cancels the recording or the recorder goes away', () => {
		expect(recorder).toMatch(/function cancel\(\)[\s\S]*?sendStop\?\.abort\(\)/);
		expect(recorder).toMatch(/onDestroy\(\(\) => \{[\s\S]*?sendStop\?\.abort\(LEAVE\)/);
	});

	it('cancels a send that is still waiting when the thread is left, through the send scope', () => {
		expect(thread).toMatch(/onDestroy\(\(\) => \{\s*alive = false;\s*leaving\.abort\(\);/);
		expect(thread).toMatch(/scopeSend\(stop, leaving\.signal, cancel\)/);
		expect(thread).toMatch(/scope\.begin\(\);/);
		expect(thread).toMatch(/signal: stop\.signal/);
	});

	it('names the conversation the send was made in, not the one open when the wait ends', () => {
		expect(thread).toMatch(/const target = id;/);
		expect(thread).toMatch(/sendFile\(\s*mod,\s*target,/);
	});
});

// The rules of the scope itself, so that turning one of them into a no-op fails here.
describe('the send scope', () => {
	const make = (reason?: unknown) => {
		const stop = new AbortController();
		const leaving = new AbortController();
		const cancel = new AbortController();
		const scope = scopeSend(stop, leaving.signal, cancel.signal);
		return { stop, leaving, cancel, scope, reason };
	};

	it('cancels a send that has not begun when the thread is left', () => {
		const t = make();
		t.leaving.abort();
		expect(t.stop.signal.aborted).toBe(true);
	});

	it('lets a send that has begun finish when the thread is left', () => {
		const t = make();
		t.scope.begin();
		t.leaving.abort();
		expect(t.stop.signal.aborted).toBe(false);
	});

	it('cancels a send that has begun when the person cancels', () => {
		const t = make();
		t.scope.begin();
		t.cancel.abort();
		expect(t.stop.signal.aborted).toBe(true);
	});

	it('lets a send that has begun finish when the recorder goes away, as a file does', () => {
		const t = make();
		t.scope.begin();
		t.cancel.abort(LEAVE);
		expect(t.stop.signal.aborted).toBe(false);
	});

	it('cancels a send that has not begun when the recorder goes away', () => {
		const t = make();
		t.cancel.abort(LEAVE);
		expect(t.stop.signal.aborted).toBe(true);
	});

	it('starts nothing when the thread is already left', () => {
		const stop = new AbortController();
		const gone = new AbortController();
		gone.abort();
		scopeSend(stop, gone.signal);
		expect(stop.signal.aborted).toBe(true);
	});

	it('stops listening once closed', () => {
		const t = make();
		t.scope.close();
		t.leaving.abort();
		expect(t.stop.signal.aborted).toBe(false);
	});
});

describe('the thread screen', () => {
	const page = read('../../routes/(app)/chat/[id]/+page.svelte');

	it('is keyed to the conversation, so another thread starts with nothing of this one', () => {
		expect(page).toMatch(/\{#key id\}\s*<Thread \{id\} \/>\s*\{\/key\}/);
		expect(thread).toMatch(/let \{ id \}: \{ id: string \} = \$props\(\)/);
		// Nothing of the composer lives in the page, which is reused between threads.
		expect(page).not.toMatch(/VoiceRecorder|draft|upload/);
	});

	it('keeps one upload line for each send and removes it when its own send settles', () => {
		expect(thread).toMatch(/lines = lines\.filter\(\(l\) => l\.key !== line\.key\)/);
		expect(thread).toMatch(/\{#each lines as u \(u\.key\)\}/);
		expect(thread).not.toMatch(/stopUpload/);
	});

	it('reads nothing derived after it is gone', () => {
		expect(thread).toMatch(/const user = userId;/);
		expect(thread).toMatch(/if \(!alive\) return;/);
		expect(thread).not.toMatch(/openChat\(userId\)\s*\.streamModule[\s\S]{0,40}sendFile/);
	});

	it('gives the Cancel of an upload line 44 px both ways with room round its word', () => {
		expect(thread).toMatch(
			/\.upload button\.small \{[^}]*min-block-size: var\(--touch\);[^}]*min-inline-size: var\(--touch\);[^}]*padding-inline: var\(--space-4\)/
		);
	});
});
