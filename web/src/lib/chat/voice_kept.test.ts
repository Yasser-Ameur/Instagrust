// A finished recording is never discarded until its send is accepted or the person cancels it
// (DECISIONS Revision 64). A voice message was lost when a text send
// was in flight at the moment of the tap, and again when the tap fell inside the 500 ms the guard
// holds after an action. The recording now waits for the guard, and where it cannot go it stays.
import { describe, expect, it } from 'vitest';
import { ActionGuard, QUIET_MS } from '#lib/safety/guard.ts';
import { runGuarded, WAIT_MS, type Outcome } from './run_guarded.ts';
import { deliverVoice, type Recorded } from './voice.ts';
import { ATTACH } from './words.ts';

// One fake clock for the guard and for the waiting; sleeping moves it on.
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

const recorded = (): Recorded => ({
	blob: new Blob(['some audio'], { type: 'audio/mp4' }),
	mime: 'audio/mp4',
	durationMs: 2500
});

const hooks = (log: string[], wait = false) => ({
	wait,
	start: () => log.push('start'),
	fail: () => log.push('fail'),
	end: () => {
		log.push('end');
	}
});

describe('a recording meets a guarded action', () => {
	it('goes out after the text send that was in flight when Send voice message was tapped', async () => {
		const c = clock();
		const guard = new ActionGuard(c.now);
		const log: string[] = [];
		let finishText: () => void = () => {};
		const text = runGuarded(guard, () => new Promise<void>((r) => (finishText = r)), hooks(log), c);
		expect(guard.locked()).toBe(true);
		const sent: Recorded[] = [];
		const held = recorded();
		const voice = deliverVoice(held, (r) =>
			runGuarded(
				guard,
				async () => {
					sent.push(r);
				},
				hooks(log, true),
				c
			).then((o) => o)
		);
		await c.sleep(30);
		expect(sent).toEqual([]);
		finishText();
		await text;
		const out = await voice;
		expect(sent).toEqual([held]);
		expect(out).toEqual({ kept: false, problem: '' });
	});

	it('goes out when the tap falls inside the quiet time after another action', async () => {
		const c = clock();
		const guard = new ActionGuard(c.now);
		const log: string[] = [];
		await runGuarded(guard, async () => {}, hooks(log), c);
		expect(guard.locked()).toBe(true);
		const started = c.now();
		const sent: Recorded[] = [];
		const out = await deliverVoice(recorded(), (r) =>
			runGuarded(guard, async () => void sent.push(r), hooks(log, true), c)
		);
		expect(out.kept).toBe(false);
		expect(sent).toHaveLength(1);
		expect(c.now() - started).toBeGreaterThanOrEqual(QUIET_MS - 50);
	});

	it('keeps the double tap protection of every action that does not wait', async () => {
		const c = clock();
		const guard = new ActionGuard(c.now);
		const log: string[] = [];
		await runGuarded(guard, async () => {}, hooks(log), c);
		const ran: string[] = [];
		const second = await runGuarded(guard, async () => void ran.push('x'), hooks(log), c);
		expect(second).toBe('busy');
		expect(ran).toEqual([]);
	});

	it('keeps the recording and says so when the guard never frees within the wait', async () => {
		const c = clock();
		const guard = new ActionGuard(c.now);
		const log: string[] = [];
		void runGuarded(guard, () => new Promise<void>(() => {}), hooks(log), c);
		const held = recorded();
		const sent: Recorded[] = [];
		const first = await deliverVoice(held, (r) =>
			runGuarded(guard, async () => void sent.push(r), hooks(log, true), c)
		);
		expect(c.now()).toBeGreaterThanOrEqual(1_000 + WAIT_MS);
		expect(sent).toEqual([]);
		expect(first).toEqual({ kept: true, problem: ATTACH.voiceBusy });
		expect(ATTACH.voiceBusy).toMatch(/Tap Send to try again\.$/);
	});

	it('takes a picked file the same way: it waits for the guard and goes', async () => {
		const c = clock();
		const guard = new ActionGuard(c.now);
		const log: string[] = [];
		await runGuarded(guard, async () => {}, hooks(log), c);
		const ran: string[] = [];
		const out = await runGuarded(guard, async () => void ran.push('file'), hooks(log, true), c);
		expect(out).toBe('done');
		expect(ran).toEqual(['file']);
	});
});

describe('a recording after a failed send', () => {
	it('stays, with a plain sentence, and the same recording goes on the retry', async () => {
		const held = recorded();
		const seen: Recorded[] = [];
		const answers: Outcome[] = ['failed', 'done'];
		const onsend = async (r: Recorded): Promise<Outcome> => {
			seen.push(r);
			return answers.shift() ?? 'done';
		};
		const first = await deliverVoice(held, onsend);
		expect(first).toEqual({ kept: true, problem: ATTACH.voiceKept });
		const second = await deliverVoice(held, onsend);
		expect(second).toEqual({ kept: false, problem: '' });
		expect(seen).toEqual([held, held]);
	});

	it('stays when the parent throws', async () => {
		const out = await deliverVoice(recorded(), async () => {
			throw new Error('boom');
		});
		expect(out).toEqual({ kept: true, problem: ATTACH.voiceKept });
	});

	it('uses plain sentences with no dash', () => {
		for (const s of [ATTACH.voiceBusy, ATTACH.voiceKept, ATTACH.recorded])
			expect(s).not.toMatch(/[–—]|\s-\s|--/);
	});
});
