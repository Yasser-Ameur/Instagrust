// The camera and microphone through getUserMedia, and a still photo taken from the live view.
// Every way the camera can fail ends in a plain sentence and the file picker, which stays on the
// page in every case (the words are in messages.ts).

export type CameraProblem =
	'unsupported' | 'denied' | 'microphone' | 'missing' | 'busy' | 'stopped' | 'failed';

export class CameraError extends Error {
	problem: CameraProblem;
	constructor(problem: CameraProblem) {
		super(problem);
		this.name = 'CameraError';
		this.problem = problem;
	}
}

// What a getUserMedia failure means for the reader (the DOMException names of Media Capture and
// Streams).
export function cameraProblem(error: unknown): CameraProblem {
	const name = error instanceof Error || error instanceof DOMException ? error.name : '';
	switch (name) {
		case 'NotAllowedError':
		case 'SecurityError':
		case 'PermissionDeniedError':
			return 'denied';
		case 'NotFoundError':
		case 'OverconstrainedError':
		case 'DevicesNotFoundError':
			return 'missing';
		case 'NotReadableError':
		case 'TrackStartError':
		case 'AbortError':
			return 'busy';
		default:
			return 'failed';
	}
}

export type Devices =
	{ getUserMedia?: (c: MediaStreamConstraints) => Promise<MediaStream> } | undefined;

export type Facing = 'user' | 'environment';

// The camera facing the given way, with the microphone when sound is wanted. Rejects with a
// CameraError. A refusal with sound asked for is tried once more without it: when the camera alone
// opens, the microphone was the one refused, and the reader is told so.
export async function openCamera(
	sound: boolean,
	facing: Facing = 'environment',
	devices: Devices = globalThis.navigator?.mediaDevices
): Promise<MediaStream> {
	// No mediaDevices: an old browser, or a page not served over HTTPS.
	if (typeof devices?.getUserMedia !== 'function') throw new CameraError('unsupported');
	const ask = (audio: boolean) =>
		devices.getUserMedia!({
			video: { facingMode: facing, width: { ideal: 1920 }, height: { ideal: 1920 } },
			audio
		});
	try {
		return await ask(sound);
	} catch (e) {
		const problem = cameraProblem(e);
		if (!sound || problem !== 'denied') throw new CameraError(problem);
	}
	let silent: MediaStream;
	try {
		silent = await ask(false);
	} catch (e) {
		throw new CameraError(cameraProblem(e));
	}
	closeCamera(silent);
	throw new CameraError('microphone');
}

export function closeCamera(stream: MediaStream | null): void {
	for (const track of stream?.getTracks() ?? []) track.stop();
}

// The frame on screen as a JPEG file, which then goes through the same preparation as a chosen
// photo (normalizePhoto).
export async function takePhoto(video: HTMLVideoElement): Promise<File> {
	const track = (video.srcObject as MediaStream | null)?.getVideoTracks?.()[0];
	if (track && track.readyState !== 'live') throw new CameraError('stopped');
	const canvas = document.createElement('canvas');
	canvas.width = video.videoWidth;
	canvas.height = video.videoHeight;
	const context = canvas.getContext('2d');
	if (!context || canvas.width === 0 || canvas.height === 0) throw new CameraError('failed');
	context.drawImage(video, 0, 0);
	const blob = await new Promise<Blob | null>((done) => canvas.toBlob(done, 'image/jpeg', 0.95));
	if (!blob) throw new CameraError('failed');
	return new File([blob], 'photo.jpg', { type: 'image/jpeg' });
}
