// A refused microphone gives a plain sentence and leaves the button working. Every track the
// session opened is stopped on every way out.
import { describe, expect, it, vi } from 'vitest';
import { VoiceSession, micFailure } from './voice.ts';
import { ATTACH } from './words.ts';

const denied = (name: string) => Object.assign(new Error('x'), { name });

function deps(getUserMedia: () => Promise<unknown>) {
	const track = { stop: vi.fn() };
	const stream = { getTracks: () => [track] };
	class Recorder {
		static isTypeSupported = () => true;
		state = 'inactive';
		mimeType = 'audio/webm;codecs=opus';
		ondataavailable: ((e: { data: Blob }) => void) | null = null;
		onstop: (() => void) | null = null;
		constructor(
			public s: unknown,
			public o?: { mimeType?: string }
		) {}
		start() {
			this.state = 'recording';
		}
		stop() {
			this.state = 'inactive';
			this.ondataavailable?.({ data: new Blob(['abc'], { type: this.mimeType }) });
			this.onstop?.();
		}
	}
	return {
		track,
		deps: {
			getUserMedia: async () => {
				await getUserMedia();
				return stream as unknown as MediaStream;
			},
			Recorder: Recorder as unknown as typeof MediaRecorder,
			now: () => 1000
		}
	};
}

describe('microphone refusal', () => {
	it.each([
		['NotAllowedError', 'denied'],
		['SecurityError', 'denied'],
		['NotFoundError', 'missing'],
		['NotReadableError', 'busy'],
		['AbortError', 'busy'],
		['TypeError', 'failed']
	])('maps %s to %s', (name, kind) => {
		expect(micFailure(denied(name))).toBe(kind);
	});

	it('says in one plain sentence what to do', () => {
		expect(ATTACH.micDenied).toBe(
			'The microphone is blocked. Allow it for this site in your browser settings, then tap the microphone again.'
		);
		for (const s of Object.values(ATTACH)) expect(s).not.toMatch(/[-–—]/);
	});

	it('refuses the start with the denied kind, stops nothing it never opened, and can start again', async () => {
		let fail = true;
		const { deps: d } = deps(async () => {
			if (fail) throw denied('NotAllowedError');
		});
		const session = new VoiceSession(d);
		await expect(session.start()).rejects.toMatchObject({ kind: 'denied' });
		expect(session.recording).toBe(false);
		fail = false;
		await session.start();
		expect(session.recording).toBe(true);
	});

	it('stops every track when the recording ends or is cancelled', async () => {
		const a = deps(async () => {});
		const s1 = new VoiceSession(a.deps);
		await s1.start();
		const out = await s1.finish();
		expect(out.mime).toBe('audio/webm');
		expect(a.track.stop).toHaveBeenCalledOnce();
		const b = deps(async () => {});
		const s2 = new VoiceSession(b.deps);
		await s2.start();
		s2.cancel();
		expect(b.track.stop).toHaveBeenCalledOnce();
		expect(s2.recording).toBe(false);
	});

	it('says there is no recorder where the browser has none', async () => {
		const session = new VoiceSession({
			getUserMedia: undefined,
			Recorder: undefined,
			now: () => 0
		});
		await expect(session.start()).rejects.toMatchObject({ kind: 'unsupported' });
	});
});
