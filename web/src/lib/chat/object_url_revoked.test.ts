// An object URL is revoked when its bubble goes away, when it is replaced and never twice.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it, vi } from 'vitest';
import { ObjectUrl } from './attachments.ts';

describe('ObjectUrl', () => {
	it('revokes the URL it made when released', () => {
		const make = vi.fn(() => 'blob:one');
		const revoke = vi.fn();
		const url = new ObjectUrl(make, revoke);
		expect(url.make(new Blob(['x']))).toBe('blob:one');
		expect(revoke).not.toHaveBeenCalled();
		url.release();
		expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:one');
		url.release();
		expect(revoke).toHaveBeenCalledOnce();
	});
	it('revokes the one it replaces', () => {
		let n = 0;
		const revoke = vi.fn();
		const url = new ObjectUrl(() => `blob:${++n}`, revoke);
		url.make(new Blob(['a']));
		url.make(new Blob(['b']));
		expect(revoke.mock.calls).toEqual([['blob:1']]);
		url.release();
		expect(revoke.mock.calls).toEqual([['blob:1'], ['blob:2']]);
	});
	it('is released by the bubble when it is destroyed', () => {
		const src = readFileSync(
			fileURLToPath(new URL('../components/AttachmentBubble.svelte', import.meta.url)),
			'utf8'
		);
		expect(src).toMatch(/onDestroy\(\(\) => [a-z]+\.release\(\)\)/);
		expect(src).not.toMatch(/URL\.createObjectURL/);
	});
});
