// What the capture page asks before the reader leaves it: nothing while nothing would be lost, a
// question while a recording runs or a file is prepared or uploaded.
import { describe, expect, it } from 'vitest';
import { LEAVE_RECORDING, LEAVE_UPLOAD, leaveQuestion } from './leave.ts';

describe('leaveQuestion', () => {
	it('asks before a running recording is thrown away', () => {
		expect(leaveQuestion('recording')).toBe(LEAVE_RECORDING);
	});

	it('asks before a recording the camera cut short is thrown away, saying what was kept', () => {
		expect(leaveQuestion('partial')).toBe(
			'The camera stopped and part of a recording was kept. If you leave, it is thrown away and nothing is posted. Leave anyway?'
		);
	});

	it('asks before an upload stops, while it is prepared or sent', () => {
		expect(leaveQuestion('preparing')).toBe(LEAVE_UPLOAD);
		expect(leaveQuestion('uploading')).toBe(LEAVE_UPLOAD);
	});

	it('lets the reader go when nothing would be lost', () => {
		for (const phase of ['empty', 'opening', 'camera', 'stalled', 'uploaded', 'posted'] as const)
			expect(leaveQuestion(phase)).toBeNull();
	});

	it('words both questions as plain sentences that end in a question', () => {
		expect(LEAVE_RECORDING).toMatch(/^You are recording\..*\?$/);
		expect(LEAVE_UPLOAD).toMatch(/still uploading.*\?$/);
	});
});
