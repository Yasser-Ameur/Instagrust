import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The reels band of a phone and the stage of the wider screens, read from the markup and styles; the
// browser runs measure the same boxes on a real page.

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const reels = read('../routes/(app)/reels/+page.svelte');
const player = read('./components/ReelPlayer.svelte');

describe('the reels band on a phone', () => {
	it('gives the sound control the last 44 px slot and the camera the one before it', () => {
		expect(player).toMatch(
			/\.sound \{\s*inset-block-start: calc\(env\(safe-area-inset-top\) \+ 2px\);/
		);
		expect(player).toMatch(/inset-inline-end: var\(--space-1\);/);
		expect(reels).toMatch(
			/\.modes-row \.new \{\s*margin-inline-end: calc\(var\(--touch\) \+ var\(--space-1\) \* 2\);/
		);
	});

	it('shares one stage width between the frame and the up and down buttons from 768 px', () => {
		expect(reels).toMatch(
			/--stage-w: min\(calc\(100% - 256px\), calc\(var\(--room\) \* 9 \/ 16\)\);/
		);
		expect(player).toMatch(/max-inline-size: var\(--stage-w, calc\(100% - 256px\)\);/);
		expect(reels).toMatch(
			/inset-inline-start: calc\(50% \+ var\(--stage-w\) \/ 2 \+ 16px \+ var\(--touch\) \+ 24px\);/
		);
		expect(player).toMatch(/inset-inline-start: calc\(100% \+ 16px\);/);
	});
});
