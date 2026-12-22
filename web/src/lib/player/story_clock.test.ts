// A photo story's five seconds: they run only from the moment the photo has loaded, stop while
// the reader pauses or holds, and resume with what was left. A tap on the left third goes back and
// anywhere else forward, mirrored in a right to left page.
import { describe, expect, it } from 'vitest';
import { StoryClock, tapAction } from './story_clock.ts';

describe('StoryClock', () => {
	it('gives a photo five seconds, counted from its start', () => {
		const clock = new StoryClock();
		expect(clock.running).toBe(false);
		expect(clock.remaining(10_000)).toBe(5000);
		clock.start(10_000);
		expect(clock.running).toBe(true);
		expect(clock.remaining(12_000)).toBe(3000);
		expect(clock.remaining(16_000)).toBe(0);
	});

	it('keeps the first start when started again while it runs', () => {
		const clock = new StoryClock();
		clock.start(0);
		clock.start(3000);
		expect(clock.remaining(4000)).toBe(1000);
	});

	it('keeps what was used while paused and resumes with the rest', () => {
		const clock = new StoryClock();
		clock.start(0);
		clock.pause(2000);
		expect(clock.running).toBe(false);
		expect(clock.remaining(9000)).toBe(3000);
		clock.start(9000);
		expect(clock.remaining(10_000)).toBe(2000);
		clock.pause(10_000);
		clock.pause(11_000);
		expect(clock.remaining(20_000)).toBe(2000);
	});

	it('starts afresh for the next story', () => {
		const clock = new StoryClock();
		clock.start(0);
		clock.pause(4000);
		clock.reset();
		expect(clock.remaining(5000)).toBe(5000);
		expect(clock.running).toBe(false);
	});
});

describe('tapAction', () => {
	it('goes back on the left third and forward on the rest', () => {
		expect(tapAction(10, 300, false)).toBe('previous');
		expect(tapAction(99, 300, false)).toBe('previous');
		expect(tapAction(101, 300, false)).toBe('next');
		expect(tapAction(290, 300, false)).toBe('next');
	});

	it('mirrors the zones in a right to left page', () => {
		expect(tapAction(290, 300, true)).toBe('previous');
		expect(tapAction(10, 300, true)).toBe('next');
	});
});
