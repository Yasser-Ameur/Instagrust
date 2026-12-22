// The recorder stops itself before the server's limit, says why it stopped, and a cancelled
// recording leaves nothing behind.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MAX_RECORDING_MS, RecordingCancelled, record, recordingLabel } from './recorder.ts';

// Stands in for MediaRecorder: start, stop and the events, driven by the test.
class FakeRecorder {
	static last: FakeRecorder | null = null;
	state: 'inactive' | 'recording' = 'inactive';
	mimeType: string;
	ondataavailable: ((e: { data: Blob }) => void) | null = null;
	onstop: (() => void) | null = null;
	onerror: (() => void) | null = null;
	stops = 0;
	constructor(_stream: unknown, options?: { mimeType?: string }) {
		this.mimeType = options?.mimeType ?? 'video/webm';
		FakeRecorder.last = this;
	}
	start(): void {
		this.state = 'recording';
	}
	stop(): void {
		this.stops++;
		if (this.state === 'inactive') return;
		this.state = 'inactive';
		this.ondataavailable?.({ data: new Blob(['x'], { type: this.mimeType }) });
		this.onstop?.();
	}
	// The browser stopping by itself, as when the camera's track ends.
	endByItself(): void {
		this.stop();
	}
}

const stream = {} as MediaStream;
const Recorder = FakeRecorder as unknown as typeof MediaRecorder;

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('record', () => {
	it('stops by itself at 59 seconds, the limit the label shows', async () => {
		expect(recordingLabel(42_400)).toBe('Recording 0:42 of 0:59');
		expect(recordingLabel(MAX_RECORDING_MS)).toBe('Recording 0:59 of 0:59');
		const r = record(stream, 'video/webm', Recorder);
		vi.advanceTimersByTime(58_999);
		expect(FakeRecorder.last?.state).toBe('recording');
		vi.advanceTimersByTime(1);
		const { file, by } = await r.done;
		expect(by).toBe('limit');
		expect(file.type).toBe('video/webm');
	});

	it('says the reader stopped it, or the browser did when the camera went away', async () => {
		const a = record(stream, 'video/webm', Recorder);
		a.stop();
		expect((await a.done).by).toBe('reader');
		const b = record(stream, 'video/webm', Recorder);
		FakeRecorder.last?.endByItself();
		expect((await b.done).by).toBe('ended');
	});

	it('settles a cancelled recording as cancelled and drops its handlers', async () => {
		const r = record(stream, 'video/webm', Recorder);
		const recorder = FakeRecorder.last!;
		r.cancel();
		await expect(r.done).rejects.toBeInstanceOf(RecordingCancelled);
		expect(recorder.ondataavailable).toBeNull();
		expect(recorder.onstop).toBeNull();
		expect(recorder.state).toBe('inactive');
		// The time limit no longer does anything.
		vi.advanceTimersByTime(60_000);
		expect(recorder.stops).toBe(1);
	});
});
