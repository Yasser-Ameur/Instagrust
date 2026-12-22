// The camera's life on the capture page: one stream at a time, a stream that arrives after the
// page moved on closed at once, nothing left running after the page goes, a track that ends
// reported, and a refused microphone told apart from a refused camera.
import { describe, expect, it, vi } from 'vitest';
import { CameraError, closeCamera } from './camera.ts';
import { CameraSession, facingFor, nothingChosen } from './camera_session.ts';

class Track {
	readyState: 'live' | 'ended' = 'live';
	kind: string;
	private listeners: (() => void)[] = [];
	constructor(kind: string) {
		this.kind = kind;
	}
	stop(): void {
		this.readyState = 'ended';
	}
	addEventListener(_type: 'ended', fn: () => void): void {
		this.listeners.push(fn);
	}
	// The device went away: the browser ends the revision and fires `ended`.
	lose(): void {
		this.readyState = 'ended';
		for (const fn of this.listeners) fn();
	}
}

function fakeStream(audio: boolean) {
	const video = new Track('video');
	const tracks = audio ? [video, new Track('audio')] : [video];
	return {
		video,
		tracks,
		stream: {
			getTracks: () => tracks,
			getVideoTracks: () => [video]
		} as unknown as MediaStream
	};
}

// getUserMedia answering when the test says, in order.
function devices() {
	const pending: {
		c: MediaStreamConstraints;
		answer: (s: MediaStream) => void;
		refuse: (e: unknown) => void;
	}[] = [];
	return {
		pending,
		getUserMedia: (c: MediaStreamConstraints) =>
			new Promise<MediaStream>((answer, refuse) => pending.push({ c, answer, refuse }))
	};
}

const denied = () => Object.assign(new Error('denied'), { name: 'NotAllowedError' });

describe('facingFor', () => {
	it('opens the front camera for a story or a reel and the rear one for a photo or a video', () => {
		expect(facingFor('story')).toBe('user');
		expect(facingFor('reel')).toBe('user');
		expect(facingFor('photo')).toBe('environment');
		expect(facingFor('video')).toBe('environment');
	});
});

describe('closeCamera', () => {
	it('stops every track of the stream', () => {
		const s = fakeStream(true);
		closeCamera(s.stream);
		expect(s.tracks.every((t) => t.readyState === 'ended')).toBe(true);
	});
});

describe('CameraSession', () => {
	it('asks for the facing it is given, with sound only when wanted', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const opened = session.open(true, 'user');
		expect(d.pending[0].c).toMatchObject({ video: { facingMode: 'user' }, audio: true });
		d.pending[0].answer(fakeStream(true).stream);
		expect(await opened).not.toBeNull();
	});

	it('closes the stream it holds before it opens another', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const first = fakeStream(false);
		const a = session.open(false, 'user');
		d.pending[0].answer(first.stream);
		await a;
		const b = session.open(false, 'environment');
		expect(first.video.readyState).toBe('ended');
		d.pending[1].answer(fakeStream(false).stream);
		await b;
	});

	it('closes a stream that arrives after the page moved on, and gives nothing back', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const late = fakeStream(true);
		const opened = session.open(true, 'environment');
		session.close();
		d.pending[0].answer(late.stream);
		expect(await opened).toBeNull();
		expect(late.tracks.every((t) => t.readyState === 'ended')).toBe(true);
		expect(session.stream).toBeNull();
	});

	it('leaves nothing running once destroyed, a late stream included', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const held = fakeStream(true);
		const a = session.open(true, 'environment');
		d.pending[0].answer(held.stream);
		await a;
		const late = fakeStream(true);
		const b = session.open(true, 'user');
		session.destroy();
		d.pending[1].answer(late.stream);
		expect(await b).toBeNull();
		expect(held.tracks.every((t) => t.readyState === 'ended')).toBe(true);
		expect(late.tracks.every((t) => t.readyState === 'ended')).toBe(true);
		const c = session.open(true, 'user');
		expect(await c).toBeNull();
		expect(d.pending).toHaveLength(2);
	});

	it('reports a track that ends while it is held, and not one of a stream it closed', async () => {
		const d = devices();
		const onEnded = vi.fn();
		const session = new CameraSession({ devices: d, onEnded });
		const first = fakeStream(false);
		const a = session.open(false, 'user');
		d.pending[0].answer(first.stream);
		await a;
		expect(session.live()).toBe(true);
		const second = fakeStream(false);
		const b = session.open(false, 'environment');
		d.pending[1].answer(second.stream);
		await b;
		first.video.lose();
		expect(onEnded).not.toHaveBeenCalled();
		second.video.lose();
		expect(onEnded).toHaveBeenCalledTimes(1);
		expect(session.live()).toBe(false);
	});

	it('tells a refused microphone from a refused camera', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const opened = session.open(true, 'environment');
		d.pending[0].refuse(denied());
		await vi.waitFor(() => expect(d.pending).toHaveLength(2));
		expect(d.pending[1].c.audio).toBe(false);
		const silent = fakeStream(false);
		d.pending[1].answer(silent.stream);
		await expect(opened).rejects.toMatchObject({ problem: 'microphone' });
		expect(silent.video.readyState).toBe('ended');

		const again = session.open(true, 'environment');
		d.pending[2].refuse(denied());
		await vi.waitFor(() => expect(d.pending).toHaveLength(4));
		d.pending[3].refuse(denied());
		await expect(again).rejects.toEqual(new CameraError('denied'));
	});
});

const busy = () => Object.assign(new Error('in use'), { name: 'NotReadableError' });

describe('CameraSession.photo', () => {
	it('gives the photo taken while the camera stayed open', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const a = session.open(false, 'user');
		d.pending[0].answer(fakeStream(false).stream);
		await a;
		const file = new File(['x'], 'photo.jpg', { type: 'image/jpeg' });
		expect(await session.photo(async () => file)).toBe(file);
	});

	it('gives nothing when the camera was closed while the photo was taken', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const a = session.open(false, 'user');
		d.pending[0].answer(fakeStream(false).stream);
		await a;
		let finish: (f: File) => void = () => {};
		const taking = session.photo(() => new Promise<File>((r) => (finish = r)));
		// The reader closes the camera, or picks another kind, while the picture is encoded.
		session.close();
		finish(new File(['x'], 'photo.jpg', { type: 'image/jpeg' }));
		expect(await taking).toBeNull();
	});
});

describe('CameraSession.switchTo', () => {
	it('opens the other camera', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const a = session.open(false, 'user');
		d.pending[0].answer(fakeStream(false).stream);
		await a;
		const b = session.switchTo(false, 'environment', 'user');
		const other = fakeStream(false);
		d.pending[1].answer(other.stream);
		expect(await b).toEqual({ stream: other.stream, switched: true });
		expect(d.pending[1].c).toMatchObject({ video: { facingMode: 'environment' } });
	});

	it('lets the camera in use go before it asks for the other, as most devices open one at a time', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const a = session.open(false, 'user');
		const first = fakeStream(false);
		d.pending[0].answer(first.stream);
		await a;
		void session.switchTo(false, 'environment', 'user');
		expect(d.pending).toHaveLength(2);
		expect(first.video.readyState).toBe('ended');
	});

	it('opens the camera that worked again when the other one cannot be opened', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const a = session.open(false, 'user');
		d.pending[0].answer(fakeStream(false).stream);
		await a;
		const b = session.switchTo(false, 'environment', 'user');
		d.pending[1].refuse(busy());
		await vi.waitFor(() => expect(d.pending).toHaveLength(3));
		expect(d.pending[2].c).toMatchObject({ video: { facingMode: 'user' } });
		const back = fakeStream(false);
		d.pending[2].answer(back.stream);
		expect(await b).toEqual({ stream: back.stream, switched: false });
		expect(session.live()).toBe(true);
	});

	// Close, or a file picked, while the other camera is still being asked for: both close the
	// session. The camera that worked must not come back once the other one fails.
	it('opens nothing again when the camera was closed during the switch and the other one fails', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const first = fakeStream(true);
		const a = session.open(true, 'user');
		d.pending[0].answer(first.stream);
		await a;
		const b = session.switchTo(true, 'environment', 'user');
		session.close();
		d.pending[1].refuse(busy());
		expect(await b).toEqual({ stream: null, switched: false });
		expect(d.pending).toHaveLength(2);
		expect(session.stream).toBeNull();
		expect(first.tracks.map((t) => t.readyState)).toEqual(['ended', 'ended']);
	});

	it('closes the camera that worked when the camera was closed while it was opened again', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const a = session.open(true, 'user');
		d.pending[0].answer(fakeStream(true).stream);
		await a;
		const b = session.switchTo(true, 'environment', 'user');
		d.pending[1].refuse(busy());
		await vi.waitFor(() => expect(d.pending).toHaveLength(3));
		session.close();
		const back = fakeStream(true);
		d.pending[2].answer(back.stream);
		expect((await b).stream).toBeNull();
		expect(session.stream).toBeNull();
		expect(back.tracks.map((t) => t.readyState)).toEqual(['ended', 'ended']);
	});
});

describe('nothingChosen', () => {
	it('closes a camera still held, so going back to nothing chosen shows no camera', async () => {
		const d = devices();
		const session = new CameraSession({ devices: d, onEnded: () => {} });
		const a = session.open(false, 'user');
		const held = fakeStream(true);
		d.pending[0].answer(held.stream);
		await a;
		expect(nothingChosen(session)).toBe('empty');
		expect(held.tracks.map((t) => t.readyState)).toEqual(['ended', 'ended']);
		expect(session.live()).toBe(false);
	});
});
