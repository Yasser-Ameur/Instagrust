// What the capture page asks before the reader leaves it, by the page's phase: a running
// recording, a recording the camera cut short and a file being prepared or uploaded would be
// lost, so the reader is asked first.
export type CapturePhase =
	| 'empty'
	| 'opening'
	| 'camera'
	| 'recording'
	| 'partial'
	| 'preparing'
	| 'uploading'
	| 'stalled'
	| 'uploaded'
	| 'posting'
	| 'posted';

export const LEAVE_RECORDING =
	'You are recording. If you leave, the recording is thrown away and nothing is posted. Leave anyway?';
export const LEAVE_PARTIAL =
	'The camera stopped and part of a recording was kept. If you leave, it is thrown away and nothing is posted. Leave anyway?';
export const LEAVE_UPLOAD =
	'Your file is still uploading. If you leave, the upload stops and nothing is posted. Leave anyway?';

export function leaveQuestion(phase: CapturePhase): string | null {
	if (phase === 'recording') return LEAVE_RECORDING;
	if (phase === 'partial') return LEAVE_PARTIAL;
	if (phase === 'preparing' || phase === 'uploading') return LEAVE_UPLOAD;
	return null;
}
