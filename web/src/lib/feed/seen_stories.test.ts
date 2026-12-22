import { describe, expect, it } from 'vitest';
import { isSeen, markSeen, readSeen } from './seen_stories.ts';

const store = () => {
	const m = new Map<string, string>();
	return {
		getItem: (k: string) => m.get(k) ?? null,
		setItem: (k: string, v: string) => void m.set(k, v)
	};
};

describe('seen stories', () => {
	it('is new until opened, seen after, new again when a later story comes', () => {
		const s = store();
		let seen = readSeen(s);
		expect(isSeen(seen, 'u1', '2026-01-01T10:00:00Z')).toBe(false);
		seen = markSeen(seen, 'u1', '2026-01-01T10:00:00Z', s);
		expect(isSeen(seen, 'u1', '2026-01-01T10:00:00Z')).toBe(true);
		expect(isSeen(readSeen(s), 'u1', '2026-01-01T09:00:00Z')).toBe(true);
		expect(isSeen(readSeen(s), 'u1', '2026-01-01T11:00:00Z')).toBe(false);
		expect(isSeen(readSeen(s), 'u2', '2026-01-01T09:00:00Z')).toBe(false);
	});

	it('treats broken storage as nothing seen', () => {
		expect(readSeen({ getItem: () => '[1,2]' })).toEqual({});
		expect(readSeen({ getItem: () => '{bad' })).toEqual({});
		expect(readSeen({ getItem: () => JSON.stringify({ a: 1, b: 'x' }) })).toEqual({ b: 'x' });
		expect(readSeen(undefined)).toEqual({});
		expect(
			markSeen({}, 'a', 'x', {
				setItem: () => {
					throw new Error('full');
				}
			})
		).toEqual({ a: 'x' });
	});
});
