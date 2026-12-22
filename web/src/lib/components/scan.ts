// Reading a link code with the camera (DECISIONS Revision 65, B6). The browser's BarcodeDetector is
// used where there is one; jsQR reads the frame where there is not, or where the detector found
// nothing. A camera that cannot be had gives a sentence that names the way on without it: the code
// is typed or pasted. Nothing here touches the page, so a test drives it with plain objects.

export type CameraFailureKind = 'denied' | 'none' | 'busy' | 'unsupported' | 'other';

const WAY_ON = 'Type or paste the code instead.';

const SENTENCES: Record<CameraFailureKind, string> = {
	denied: `This browser was not allowed to use the camera. ${WAY_ON}`,
	none: `No camera was found on this device. ${WAY_ON}`,
	busy: `The camera is in use by another app. ${WAY_ON}`,
	unsupported: `This browser cannot use the camera here. ${WAY_ON}`,
	other: `The camera did not start. ${WAY_ON}`
};

export function cameraFailure(e: unknown): { kind: CameraFailureKind; sentence: string } {
	const name = e instanceof Error ? e.name : '';
	const kind: CameraFailureKind =
		name === 'NotAllowedError' || name === 'SecurityError' || name === 'PermissionDeniedError'
			? 'denied'
			: name === 'NotFoundError' ||
				  name === 'OverconstrainedError' ||
				  name === 'DevicesNotFoundError'
				? 'none'
				: name === 'NotReadableError' || name === 'AbortError' || name === 'TrackStartError'
					? 'busy'
					: 'other';
	return { kind, sentence: SENTENCES[kind] };
}

export type CameraResult =
	{ ok: true; stream: MediaStream } | { ok: false; kind: CameraFailureKind; sentence: string };

export async function openCamera(
	devices: MediaDevices | undefined = globalThis.navigator?.mediaDevices
): Promise<CameraResult> {
	if (!devices || typeof devices.getUserMedia !== 'function')
		return { ok: false, kind: 'unsupported', sentence: SENTENCES.unsupported };
	try {
		const stream = await devices.getUserMedia({
			video: { facingMode: { ideal: 'environment' } },
			audio: false
		});
		return { ok: true, stream };
	} catch (e) {
		return { ok: false, ...cameraFailure(e) };
	}
}

export type Frame = { data: Uint8ClampedArray; width: number; height: number };
export type Detector = { detect(source: unknown): Promise<{ rawValue: string }[]> };
type Reader = (data: Uint8ClampedArray, width: number, height: number) => { data: string } | null;

// The text of the code in a frame, or null. The detector reads the frame's ImageData where it can.
export async function decodeFrame(
	frame: Frame,
	detector: Detector | null,
	read: Reader
): Promise<string | null> {
	if (detector) {
		try {
			const found = await detector.detect(frame);
			if (found.length > 0 && found[0].rawValue) return found[0].rawValue;
		} catch {
			// A detector that fails is no reason to give up: the library reads the frame.
		}
	}
	return read(frame.data, frame.width, frame.height)?.data ?? null;
}

// The browser's detector for QR codes, when it has one.
export function qrDetector(): Detector | null {
	const Ctor = (globalThis as { BarcodeDetector?: new (o: { formats: string[] }) => Detector })
		.BarcodeDetector;
	if (!Ctor) return null;
	try {
		return new Ctor({ formats: ['qr_code'] });
	} catch {
		return null;
	}
}
