import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The plumbing between the upkeep and the page has no DOM test here, so the two ends are pinned
// in the source, as the Remove glue is.
describe('the plumbing of the own key warning', () => {
	const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

	it('has the signed in layout hand the upkeep a callback that records the warning for its user', () => {
		const layout = read('../../routes/(app)/+layout.svelte');
		expect(layout).toMatch(/onKeyWarning: \(foreign\) => setKeyWarning\(userId, foreign\)/);
	});

	it('has the devices page say the sentence for the signed in user, and only then', () => {
		const page = read('../../routes/(app)/settings/devices/+page.svelte');
		expect(page).toMatch(/keyWarning\(userId\) \? DEVICES_TEXT\.keyChanged : ''/);
		expect(page).toMatch(/setKeyWarning\(userId, result === 'foreign_key'\)/);
	});
});
