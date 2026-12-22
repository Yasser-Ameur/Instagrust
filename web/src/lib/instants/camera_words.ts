import type { CameraProblem } from '#lib/capture/camera.ts';
import { cameraMessage } from '#lib/capture/messages.ts';

// The camera sentences of the other capture screens end with an offer to choose a file instead.
// An Instant is taken with the camera at the moment of sending and takes no file, so the offer is
// cut off.
export function cameraSentence(problem: CameraProblem): string {
	return cameraMessage(problem)
		.replace(/,? or choose a file instead\./, '.')
		.replace(/ Choose a file instead\./, '');
}
