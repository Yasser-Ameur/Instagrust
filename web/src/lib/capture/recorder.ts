// Video recording with MediaRecorder. The recording specification sets no type a browser must
// record, so the type is probed at run time and the type the recorder really chose is read back
// from `recorder.mimeType` before the file is declared to the upload route (research v3 section 3).

// Asked in this order: MP4 first (Safari records only MP4, Chromium from 126 records both), then
// WebM. The server transcodes every upload, so the order only decides the container sent.
export const RECORDER_TYPES = [
	'video/mp4;codecs=avc1.42E01F,mp4a.40.2',
	'video/mp4',
	'video/webm;codecs=vp9,opus',
	'video/webm;codecs=vp8,opus',
	'video/webm'
];

// The server refuses a video longer than `media.max_video_duration_ms` (DESIGN 4.9.4, too_long),
// which GET /meta publishes. A recording stops a second before it, because a container's last frame
// and the recorder's one second chunks can carry a stop past the limit, and never after 59 s, the
// cap of a recording whatever the limit; the label shows that limit, "of 0:59". Where a second
// before it would leave under a second (a limit of two seconds or less), it stops at half the limit,
// so the stop is under the limit at every length the configuration takes.
export const MAX_RECORDING_MS = 59_000;

export function recordingLimitMs(publishedMs: number | null | undefined): number {
	if (typeof publishedMs !== 'number' || !Number.isFinite(publishedMs)) return MAX_RECORDING_MS;
	return Math.min(MAX_RECORDING_MS, Math.max(Math.floor(publishedMs / 2), publishedMs - 1000));
}

function clock(ms: number): string {
	const s = Math.floor(ms / 1000);
	return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

// The words shown while recording, such as "Recording 0:42 of 0:59".
export function recordingLabel(elapsedMs: number, limitMs: number = MAX_RECORDING_MS): string {
	return `Recording ${clock(elapsedMs)} of ${clock(limitMs)}`;
}

// Why a recording ended: the reader's Stop, the time limit, or the browser, as when the camera's
// track ended (a device unplugged, a permission taken back).
export type StoppedBy = 'reader' | 'limit' | 'ended';

export class RecordingCancelled extends Error {
	constructor() {
		super('recording cancelled');
		this.name = 'RecordingCancelled';
	}
}

type RecorderClass = { isTypeSupported?: (type: string) => boolean };

// The type to ask the recorder for: null where there is no MediaRecorder, '' where it claims none
// of the list (it then records its own default, read back afterwards).
export function probeRecorderType(recorder: RecorderClass | undefined): string | null {
	if (!recorder) return null;
	// The class itself, or a stand in that at least names the probe.
	if (typeof recorder !== 'function' && !('isTypeSupported' in recorder)) return null;
	const probe = recorder.isTypeSupported;
	if (typeof probe !== 'function') return '';
	for (const type of RECORDER_TYPES) {
		try {
			if (probe.call(recorder, type)) return type;
		} catch {
			// A probe that throws says nothing about this type.
		}
	}
	return '';
}

// What was recorded: the recorder's own report first, then the data's type, then the request.
export function recordedType(requested: string, recorderType: string, blobType: string): string {
	return recorderType || blobType || requested;
}

// The content type declared at POST /uploads (DESIGN 4.4.3 takes video/mp4, video/quicktime and
// video/webm), without codec parameters. A recorder that reports Matroska (a WebM file is
// Matroska) is declared as WebM, which the server's matroska,webm demuxer reads.
export function uploadTypeOf(type: string): 'video/mp4' | 'video/quicktime' | 'video/webm' | null {
	const base = type.split(';')[0].trim().toLowerCase();
	switch (base) {
		case 'video/mp4':
		case 'video/quicktime':
		case 'video/webm':
			return base;
		case 'video/x-matroska':
			return 'video/webm';
		default:
			return null;
	}
}

export type Recording = {
	// Resolves once the recording stops, with the file and what stopped it; rejects when it failed
	// or was cancelled.
	done: Promise<{ file: File; by: StoppedBy }>;
	// Stops and keeps what was recorded; `by` says why (the reader's Stop unless told otherwise).
	stop: (by?: StoppedBy) => void;
	// Stops and throws the recording away: its handlers are dropped and `done` rejects with
	// RecordingCancelled, so nothing recorded is used afterwards.
	cancel: () => void;
};

// Records the stream until stop(), cancel(), the browser stopping or MAX_RECORDING_MS. The file
// carries the container read back from the recorder; a recording whose type the server does not
// take rejects.
export function record(
	stream: MediaStream,
	requested: string,
	Recorder: typeof MediaRecorder = MediaRecorder,
	limitMs: number = MAX_RECORDING_MS
): Recording {
	const recorder = requested ? new Recorder(stream, { mimeType: requested }) : new Recorder(stream);
	const chunks: Blob[] = [];
	const state = {
		timer: undefined as ReturnType<typeof setTimeout> | undefined,
		by: 'ended' as StoppedBy,
		reject: (() => {}) as (e: Error) => void
	};
	const done = new Promise<{ file: File; by: StoppedBy }>((resolve, reject) => {
		state.reject = reject;
		recorder.ondataavailable = (e) => {
			if (e.data.size > 0) chunks.push(e.data);
		};
		recorder.onerror = () => reject(new Error('recording failed'));
		recorder.onstop = () => {
			clearTimeout(state.timer);
			const type = uploadTypeOf(recordedType(requested, recorder.mimeType, chunks[0]?.type ?? ''));
			if (!type || chunks.length === 0) return reject(new Error('nothing recorded'));
			const ext = type === 'video/mp4' ? 'mp4' : type === 'video/quicktime' ? 'mov' : 'webm';
			resolve({ file: new File(chunks, `recording.${ext}`, { type }), by: state.by });
		};
	});
	const halt = (by: StoppedBy) => {
		state.by = by;
		if (recorder.state !== 'inactive') recorder.stop();
	};
	const cancel = () => {
		clearTimeout(state.timer);
		recorder.ondataavailable = null;
		recorder.onstop = null;
		recorder.onerror = null;
		chunks.length = 0;
		if (recorder.state !== 'inactive') recorder.stop();
		state.reject(new RecordingCancelled());
	};
	// A chunk a second, so a stop by the time limit loses at most the last second.
	recorder.start(1000);
	state.timer = setTimeout(() => halt('limit'), limitMs);
	return { done, stop: (by: StoppedBy = 'reader') => halt(by), cancel };
}
