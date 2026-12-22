// A real back forward restore was not exercised in headless Chromium; this covers the listener
// the reset flow uses for it (DECISIONS Revision 46).
import { describe, expect, it } from 'vitest';
import { onRestore } from './restore.ts';

function pageshow(persisted: boolean): Event {
	return Object.assign(new Event('pageshow'), { persisted });
}

describe('the reset after a back forward restore', () => {
	it('starts again at the warning when the page came from the cache', () => {
		const target = new EventTarget();
		let restarts = 0;
		onRestore(target, () => restarts++);
		target.dispatchEvent(pageshow(false));
		expect(restarts).toBe(0);
		target.dispatchEvent(pageshow(true));
		expect(restarts).toBe(1);
	});

	it('stops listening once the flow is gone', () => {
		const target = new EventTarget();
		let restarts = 0;
		const stop = onRestore(target, () => restarts++);
		stop();
		target.dispatchEvent(pageshow(true));
		expect(restarts).toBe(0);
	});
});
