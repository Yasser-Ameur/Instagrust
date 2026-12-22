// The camera's life on the capture page. One stream is held at a time: opening closes the one
// held first, a stream that arrives after the page moved on (closed, switched, or left) is closed
// at once and never shown, and once destroyed the session opens nothing again. A held stream whose
// video track ends (a device unplugged, a permission taken back) is reported, so the page stops
// the view with a sentence and sends nothing by itself.
import { closeCamera, openCamera, type Devices, type Facing } from './camera.ts';
import type { PostKind } from './purpose.ts';

// A story or a reel is most often of the person holding the phone; a photo or a video post of
// what is in front of them.
export function facingFor(kind: PostKind): Facing {
	return kind === 'story' || kind === 'reel' ? 'user' : 'environment';
}

type Deps = { devices?: Devices; onEnded: () => void };

export class CameraSession {
	stream: MediaStream | null = null;
	private turn = 0;
	private dead = false;
	private deps: Deps;

	constructor(deps: Deps) {
		this.deps = deps;
	}

	// The new stream, or null when the page moved on before it arrived. Rejects with a CameraError.
	async open(sound: boolean, facing: Facing): Promise<MediaStream | null> {
		this.close();
		return this.attach(sound, facing, this.turn);
	}

	// Opens a camera for the turn `mine`; closed unused when the turn has moved on by its arrival.
	private async attach(sound: boolean, facing: Facing, mine: number): Promise<MediaStream | null> {
		if (this.dead) return null;
		const devices = 'devices' in this.deps ? this.deps.devices : globalThis.navigator?.mediaDevices;
		const stream = await openCamera(sound, facing, devices);
		if (this.dead || mine !== this.turn) {
			closeCamera(stream);
			return null;
		}
		this.stream = stream;
		stream.getVideoTracks()[0]?.addEventListener('ended', () => {
			if (this.stream === stream) this.deps.onEnded();
		});
		return stream;
	}

	// Switch camera: the other camera, or, when it cannot be opened, the one that worked opened
	// again (`switched` false). Rejects only when neither opens. The turn is taken before the
	// first open: once the camera is closed (Close, a picked file, the page left) nothing opens
	// again.
	async switchTo(
		sound: boolean,
		to: Facing,
		from: Facing
	): Promise<{ stream: MediaStream | null; switched: boolean }> {
		this.close();
		const mine = this.turn;
		try {
			return { stream: await this.attach(sound, to, mine), switched: true };
		} catch {
			if (this.dead || mine !== this.turn) return { stream: null, switched: false };
			return { stream: await this.attach(sound, from, mine), switched: false };
		}
	}

	// A photo taken from the held stream, or null when the camera was closed (closed, switched, the
	// kind changed or the page left) while it was taken.
	async photo(take: () => Promise<File>): Promise<File | null> {
		const mine = this.turn;
		const file = await take();
		return this.dead || mine !== this.turn ? null : file;
	}

	// Closes the stream held and any that is still on its way.
	close(): void {
		this.turn++;
		closeCamera(this.stream);
		this.stream = null;
	}

	destroy(): void {
		this.dead = true;
		this.close();
	}

	// Whether the held stream still has a working picture.
	live(): boolean {
		return this.stream?.getVideoTracks()[0]?.readyState === 'live';
	}
}

// How many cameras the device has, once the reader has allowed one (before that the browser may
// hide them). 1 when it cannot tell.
export async function cameraCount(
	devices: { enumerateDevices?: () => Promise<MediaDeviceInfo[]> } | undefined = globalThis
		.navigator?.mediaDevices
): Promise<number> {
	try {
		const all = (await devices?.enumerateDevices?.()) ?? [];
		return Math.max(1, all.filter((d) => d.kind === 'videoinput').length);
	} catch {
		return 1;
	}
}

// Going back to nothing chosen (an upload cancelled or failed): a stream still held would be one
// no view shows, so it is closed, and the page shows no camera box.
export function nothingChosen(session: CameraSession): 'empty' {
	session.close();
	return 'empty';
}
