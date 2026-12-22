// Tapping Home, Refresh or "New posts" asks for the top of the feed. The list's change keeps the
// post on screen in place by scrolling after it renders, a few ticks later than the refresh's own
// answer: when it ran after the jump to the top, the new posts ended above the screen (scrollY
// 504 for 1 new post, 1424 for 3).
import { describe, expect, it } from 'vitest';
import { topJump } from './top_jump.ts';

const tick = () => new Promise<void>((r) => setTimeout(r, 0));

// A page whose list change keeps the place: it captures where the reader is when the store
// emits, and scrolls back to it once the new posts have rendered, two ticks later.
function page(height: number) {
	const view = { y: 0 };
	const jump = topJump(() => (view.y = 0));
	async function onChange(prepended: number): Promise<void> {
		const anchor = jump.held ? null : view.y;
		await tick();
		await tick();
		if (anchor !== null) view.y = anchor + prepended * height;
	}
	return { view, jump, onChange };
}

describe('going to the top of the feed on request', () => {
	for (const n of [1, 3, 40]) {
		it(`ends at the top with ${n} new posts`, async () => {
			const p = page(460);
			p.view.y = 44;
			const done = p.jump.run(
				async () => {
					void p.onChange(n);
					return n;
				},
				async () => {
					await tick();
				},
				(found) => found > 0
			);
			expect(await done).toBe(n);
			for (let i = 0; i < 5; i++) await tick();
			expect(p.view.y).toBe(0);
		});
	}

	it('keeps the place for a change while no jump is asked', async () => {
		const p = page(460);
		p.view.y = 44;
		await p.onChange(1);
		expect(p.view.y).toBe(504);
	});

	it('stays where it is when the refresh found nothing', async () => {
		const p = page(460);
		p.view.y = 300;
		await p.jump.run(
			async () => 0,
			tick,
			(found) => found > 0
		);
		expect(p.view.y).toBe(300);
	});
});
