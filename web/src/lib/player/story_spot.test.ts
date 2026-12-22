// Where the reader was in a user's stories, kept across a full page load of the same page.
import { beforeEach, describe, expect, it, vi } from 'vitest';

function store() {
	const kept = new Map<string, string>();
	return {
		getItem: (k: string) => kept.get(k) ?? null,
		setItem: (k: string, v: string) => void kept.set(k, v),
		removeItem: (k: string) => void kept.delete(k)
	};
}

// Each test is a new document.
let spot: typeof import('./story_spot.ts');
beforeEach(async () => {
	vi.resetModules();
	spot = await import('./story_spot.ts');
});

describe('the story spot', () => {
	it('comes back after a reload of the same stories page', () => {
		const s = store();
		spot.keepSpot(() => s, '/stories/2', 1);
		expect(spot.takeSpot(() => s, '/stories/2', '/stories/2')).toBe(1);
	});

	it('is read once per document: a later stories page starts at the first story', () => {
		const s = store();
		spot.keepSpot(() => s, '/stories/2', 1);
		expect(spot.takeSpot(() => s, '/stories/2', '/stories/2')).toBe(1);
		spot.keepSpot(() => s, '/stories/2', 2);
		expect(spot.takeSpot(() => s, '/stories/2', '/stories/2')).toBe(0);
	});

	it('is not used when the document was no reload, or a reload of another page', () => {
		const s = store();
		spot.keepSpot(() => s, '/stories/2', 1);
		expect(spot.takeSpot(() => s, '/stories/2', null)).toBe(0);
		expect(s.getItem('story-spot')).toBeNull();
	});

	it('is not used for another user', async () => {
		const s = store();
		spot.keepSpot(() => s, '/stories/2', 1);
		expect(spot.takeSpot(() => s, '/stories/3', '/stories/3')).toBe(0);
	});

	it('starts at the first story when the storage throws', () => {
		const broken = () => {
			throw new DOMException('denied', 'SecurityError');
		};
		expect(() => spot.keepSpot(broken, '/stories/2', 1)).not.toThrow();
		expect(spot.takeSpot(broken, '/stories/2', '/stories/2')).toBe(0);
	});
});

describe('reloadOf', () => {
	it('is the path of a reloaded document, else null', () => {
		const entry = (type: string) =>
			[{ type, name: 'http://127.0.0.1/stories/2' }] as unknown as PerformanceEntryList;
		expect(spot.reloadOf(entry('reload'))).toBe('/stories/2');
		expect(spot.reloadOf(entry('navigate'))).toBeNull();
		expect(spot.reloadOf([])).toBeNull();
	});
});
