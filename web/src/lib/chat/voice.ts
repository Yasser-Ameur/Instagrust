// Voice notes (PRD R38): recorded with MediaRecorder from the microphone, then sent as an encrypted
// attachment of kind voice (attachments.ts). Chromium, Firefox and Safari record different
// containers, so the container is chosen by asking `isTypeSupported` in one fixed order and
// taking the first yes (DECISIONS Revision 64). The microphone is opened by a tap, never before,
// and every track is stopped on every way out.
import type { Outcome } from './run_guarded.ts';
import { ATTACH } from './words.ts';

// AAC in mp4 first, because every browser can play it back, Safari included, then Opus in webm,
// then Opus in ogg for a Firefox that records nothing else.
export const VOICE_MIMES = [
	'audio/mp4;codecs=mp4a.40.2',
	'audio/mp4',
	'audio/webm;codecs=opus',
	'audio/webm',
	'audio/ogg;codecs=opus',
	'audio/ogg'
];

// A recording stops by itself here, with what it has.
export const MAX_VOICE_MS = 10 * 60 * 1000;

// The first type of the list the browser says it can record, or '' to let it choose.
export function pickVoiceMime(isTypeSupported: ((type: string) => boolean) | undefined): string {
	if (typeof isTypeSupported !== 'function') return '';
	for (const type of VOICE_MIMES) {
		try {
			if (isTypeSupported(type)) return type;
		} catch {
			// A probe that throws counts as a no.
		}
	}
	return '';
}

// The container alone, as the message names it.
export function baseMime(type: string): string {
	const base = type.split(';')[0].trim().toLowerCase();
	return /^[a-z0-9.+-]+\/[a-z0-9.+-]+$/.test(base) ? base : 'application/octet-stream';
}

export type MicFailure = 'denied' | 'missing' | 'busy' | 'failed' | 'unsupported';

export class VoiceError extends Error {
	kind: MicFailure;
	constructor(kind: MicFailure) {
		super(kind);
		this.name = 'VoiceError';
		this.kind = kind;
	}
}

// What a getUserMedia failure means for the user.
export function micFailure(e: unknown): MicFailure {
	const name = e instanceof Error ? e.name : '';
	if (name === 'NotAllowedError' || name === 'SecurityError') return 'denied';
	if (name === 'NotFoundError' || name === 'OverconstrainedError') return 'missing';
	if (name === 'NotReadableError' || name === 'AbortError') return 'busy';
	return 'failed';
}

export const micSentence = (kind: MicFailure): string =>
	({
		denied: ATTACH.micDenied,
		missing: ATTACH.micMissing,
		busy: ATTACH.micBusy,
		failed: ATTACH.micFailed,
		unsupported: ATTACH.micUnsupported
	})[kind];

export type VoiceDeps = {
	getUserMedia: ((constraints: MediaStreamConstraints) => Promise<MediaStream>) | undefined;
	Recorder: typeof MediaRecorder | undefined;
	now: () => number;
	// Called when the recording stopped by itself at the limit.
	onLimit?: () => void;
};

export function browserVoiceDeps(onLimit?: () => void): VoiceDeps {
	const media = typeof navigator === 'undefined' ? undefined : navigator.mediaDevices;
	return {
		getUserMedia: media?.getUserMedia ? (c) => media.getUserMedia(c) : undefined,
		Recorder: typeof MediaRecorder === 'undefined' ? undefined : MediaRecorder,
		now: () => performance.now(),
		onLimit
	};
}

export type Recorded = { blob: Blob; mime: string; durationMs: number };

export class VoiceSession {
	private stream: MediaStream | null = null;
	private recorder: MediaRecorder | null = null;
	private chunks: Blob[] = [];
	private startedAt = 0;
	private endedAt = 0;
	private limit: ReturnType<typeof setTimeout> | null = null;
	private chosen = '';

	constructor(private readonly deps: VoiceDeps) {}

	get recording(): boolean {
		return this.recorder !== null && this.recorder.state === 'recording';
	}

	// Milliseconds recorded so far.
	elapsed(): number {
		if (!this.recorder) return 0;
		return Math.max(0, (this.endedAt || this.deps.now()) - this.startedAt);
	}

	// Asks for the microphone and starts. A refusal is a VoiceError, the session stays usable,
	// and a later start asks again.
	async start(): Promise<void> {
		const { getUserMedia, Recorder } = this.deps;
		if (!getUserMedia || !Recorder) throw new VoiceError('unsupported');
		if (this.recorder) return;
		let stream: MediaStream;
		try {
			stream = await getUserMedia({ audio: true });
		} catch (e) {
			throw new VoiceError(micFailure(e));
		}
		this.stream = stream;
		try {
			this.chosen = pickVoiceMime(Recorder.isTypeSupported?.bind(Recorder));
			const recorder = new Recorder(stream, this.chosen ? { mimeType: this.chosen } : undefined);
			this.chunks = [];
			recorder.ondataavailable = (e) => {
				if (e.data && e.data.size > 0) this.chunks.push(e.data);
			};
			this.recorder = recorder;
			this.startedAt = this.deps.now();
			this.endedAt = 0;
			recorder.start(1000);
		} catch {
			this.release();
			throw new VoiceError('failed');
		}
		this.limit = setTimeout(() => {
			this.limit = null;
			void this.halt().then(() => this.deps.onLimit?.());
		}, MAX_VOICE_MS);
	}

	// Stops the recorder and waits for its last piece.
	private halt(): Promise<void> {
		const recorder = this.recorder;
		if (!recorder || recorder.state === 'inactive') {
			this.stopTracks();
			return Promise.resolve();
		}
		return new Promise((resolve) => {
			recorder.onstop = () => {
				this.endedAt = this.deps.now();
				this.stopTracks();
				resolve();
			};
			try {
				recorder.stop();
			} catch {
				this.stopTracks();
				resolve();
			}
		});
	}

	// Ends the recording and hands back what was recorded.
	async finish(): Promise<Recorded> {
		if (!this.recorder) throw new VoiceError('failed');
		if (this.limit) clearTimeout(this.limit);
		this.limit = null;
		await this.halt();
		const type = this.recorder.mimeType || this.chosen || this.chunks[0]?.type || '';
		const blob = new Blob(this.chunks, { type });
		const out = { blob, mime: baseMime(type), durationMs: Math.round(this.elapsed()) };
		this.release();
		return out;
	}

	// Throws the recording away.
	cancel(): void {
		if (this.limit) clearTimeout(this.limit);
		this.limit = null;
		const recorder = this.recorder;
		if (recorder) {
			recorder.ondataavailable = null;
			recorder.onstop = null;
			try {
				if (recorder.state !== 'inactive') recorder.stop();
			} catch {
				// Already stopped.
			}
		}
		this.release();
	}

	private stopTracks(): void {
		for (const track of this.stream?.getTracks() ?? []) track.stop();
		this.stream = null;
	}

	private release(): void {
		this.stopTracks();
		this.recorder = null;
		this.chunks = [];
		this.startedAt = 0;
		this.endedAt = 0;
	}
}

// Hands a finished recording to the send and says whether the recording must stay. It goes only
// when the send was accepted (`done`); a send that waited too long for the guard, failed or threw
// leaves the recording where it is with a plain sentence, ready for another try. A recording with
// no audio in it has nothing to keep.
export async function deliverVoice(
	recorded: Recorded,
	onsend: (r: Recorded, signal?: AbortSignal) => Promise<Outcome>,
	signal?: AbortSignal
): Promise<{ kept: boolean; problem: string }> {
	if (recorded.blob.size === 0) return { kept: false, problem: ATTACH.voiceTooShort };
	let outcome: Outcome;
	try {
		outcome = await onsend(recorded, signal);
	} catch {
		outcome = 'failed';
	}
	if (outcome === 'done') return { kept: false, problem: '' };
	return { kept: true, problem: outcome === 'busy' ? ATTACH.voiceBusy : ATTACH.voiceKept };
}
