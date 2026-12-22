// What the capture page says. The upload, quota and post sentences of the photo page are reused,
// except the few that name a photo, which here name the file.
import { ApiFailure } from '#lib/api/client.ts';
import type { StorageView } from '#lib/api/types.ts';
import { postMessage, uploadMessage } from '#lib/media/messages.ts';
import { UploadFailure } from '#lib/media/upload.ts';
import type { CameraProblem } from './camera.ts';
import type { PostKind } from './purpose.ts';

const CAMERA: Record<CameraProblem, string> = {
	unsupported: 'This browser cannot use the camera here. Choose a file instead.',
	denied:
		'Camera access was refused. Allow it in the browser settings for this site, or choose a file instead.',
	microphone:
		'Microphone access was refused, so the camera cannot record. Allow it in the browser settings for this site, or choose a file instead.',
	missing: 'No camera was found. Choose a file instead.',
	busy: 'The camera is in use by another app. Close that app and try again, or choose a file instead.',
	stopped: 'The camera stopped. Use the camera again, or choose a file instead.',
	failed: 'The camera could not be started. Try again, or choose a file instead.'
};

export function cameraMessage(problem: CameraProblem): string {
	return CAMERA[problem];
}

// A recording that ended because the camera stopped: kept for the reader to use or discard,
// never sent by itself.
export const PARTIAL_RECORDING =
	'The camera stopped during the recording. Use what was recorded, or discard it.';
// Shown before recording a reel while the camera's picture is not taller than wide.
export const REEL_NOT_VERTICAL =
	'The camera picture is square or wider than tall. A reel must be a vertical video, so hold the phone upright before you record.';
// Switch camera failed: the camera that worked is open again.
// The browser is asking the person; the request stays open until they answer.
export const WAITING_FOR_CAMERA =
	'Waiting for permission. Allow the camera in your browser, or choose a file instead.';

export const SWITCH_FAILED = 'The other camera could not be opened.';

export const NO_RECORDER = 'This browser cannot record video. Choose a video file instead.';
export const RECORDING_FAILED = 'The recording failed. Try again, or choose a file instead.';
export const NOT_A_VIDEO =
	'This file is not a video the app can use. Choose an MP4, MOV or WebM video.';

// A file of the wrong medium for the kind.
export function wrongMedium(kind: PostKind): string {
	switch (kind) {
		case 'photo':
			return 'A photo post takes a photo. Choose a photo.';
		case 'video':
			return 'A video post takes a video. Choose a video.';
		case 'reel':
			return 'A reel takes a video. Choose a video.';
		case 'story':
			return 'A story takes a photo or a video. Choose one of those.';
	}
}

const GONE = 'The uploaded file is no longer available. Choose it again.';

export function captureUploadMessage(f: UploadFailure, storage: StorageView | null, now: Date) {
	switch (f.kind) {
		case 'unsupported_type':
			return 'This type of file cannot be uploaded here. Choose a JPEG, PNG or WebP photo, or an MP4, MOV or WebM video.';
		case 'gone':
			return 'This upload expired before it finished. Choose the file again.';
		case 'incomplete':
			return 'The upload did not arrive whole. Choose the file again.';
		default:
			return uploadMessage(f, storage, now);
	}
}

export function capturePostMessage(failure: unknown): string {
	if (failure instanceof ApiFailure && failure.code === 'not_found') return GONE;
	return postMessage(failure);
}
