// The target mapping of a notice: the moderator says what the address points to, sees what the
// server resolved, and only then confirms; nothing is mapped before.
import { describe, expect, it, vi } from 'vitest';
import { ApiFailure } from '#lib/api/client.ts';
import type { PostView } from '#lib/api/types.ts';
import { MapControl, idProblem, suggestTarget } from './map.ts';

const post = { id: '9', caption: 'hello' } as PostView;

describe('the suggestion from the address', () => {
	it('reads a post, and a comment of a post, on any host', () => {
		expect(suggestTarget('https://example.org/p/123')).toEqual({ type: 'post', id: '123' });
		expect(suggestTarget('https://x.test/p/123/')).toEqual({ type: 'post', id: '123' });
		expect(suggestTarget('https://x.test/p/123/c/456')).toEqual({ type: 'comment', id: '456' });
	});

	it('reads nothing from an account address, which holds a username and no number', () => {
		expect(suggestTarget('https://x.test/u/ada_l')).toBeNull();
		expect(suggestTarget('not a url')).toBeNull();
		expect(suggestTarget(null)).toBeNull();
		expect(suggestTarget('https://x.test/p/12ab')).toBeNull();
	});
});

describe('the number', () => {
	it('is required and digits only', () => {
		expect(idProblem('')).toMatch(/Enter the number/);
		expect(idProblem('12a')).toMatch(/digits only/);
		expect(idProblem(' 123 ')).toBeNull();
	});
});

describe('the mapping', () => {
	function make(over: Partial<Record<'post' | 'mapTarget', ReturnType<typeof vi.fn>>> = {}) {
		const api = {
			post: over.post ?? vi.fn().mockResolvedValue(post),
			mapTarget: over.mapTarget ?? vi.fn().mockResolvedValue(undefined)
		};
		const mapped = vi.fn();
		const clock = { t: 0 };
		const c = new MapControl(
			'42',
			api as never,
			() => {},
			mapped,
			() => clock.t
		);
		return { c, api, mapped, clock };
	}

	it('shows the post the server found before anything is mapped', async () => {
		const { c, api } = make();
		await c.lookup('post', ' 9 ');
		expect(c.stage).toBe('found');
		expect(c.found).toBe(post);
		expect(api.post).toHaveBeenCalledWith('9');
		expect(api.mapTarget).not.toHaveBeenCalled();
	});

	it('maps only after the confirmation, with the report, the type and the number', async () => {
		const { c, api, mapped, clock } = make();
		await c.lookup('post', '9');
		clock.t = 5000;
		await c.confirm();
		expect(api.mapTarget).toHaveBeenCalledWith('42', 'post', '9');
		expect(mapped).toHaveBeenCalledTimes(1);
		expect(c.stage).toBe('done');
	});

	it('cannot confirm before it looked', async () => {
		const { c, api } = make();
		await c.confirm();
		expect(api.mapTarget).not.toHaveBeenCalled();
	});

	it('checks a comment or an account at confirmation, since the server has no lookup for them', async () => {
		const { c, api } = make();
		await c.lookup('comment', '7');
		expect(api.post).not.toHaveBeenCalled();
		expect(c.stage).toBe('found');
		expect(c.found).toBeNull();
	});

	it('refuses a bad number without asking the server', async () => {
		const { c, api } = make();
		await c.lookup('post', 'x');
		expect(c.stage).toBe('form');
		expect(c.error).toMatch(/digits only/);
		expect(api.post).not.toHaveBeenCalled();
	});

	it('says what went wrong, and stays where it was, with what was typed', async () => {
		const { c, clock } = make({
			mapTarget: vi.fn().mockRejectedValue(new ApiFailure('validation_failed', 422, 'raw'))
		});
		await c.lookup('post', '9');
		clock.t = 5000;
		await c.confirm();
		expect(c.stage).toBe('found');
		expect(c.error).toMatch(/cannot be mapped now/);
		expect(c.id).toBe('9');
	});

	it('says the post is not there when the lookup answers 404', async () => {
		const { c } = make({ post: vi.fn().mockRejectedValue(new ApiFailure('not_found', 404, 'x')) });
		await c.lookup('post', '9');
		expect(c.stage).toBe('form');
		expect(c.error).toBe('This post is not there any more.');
	});

	it('keeps the mapping when reading what the server resolved fails', async () => {
		const { c, clock } = make();
		const failing = new MapControl(
			'42',
			{ post: vi.fn().mockResolvedValue(post), mapTarget: vi.fn().mockResolvedValue(undefined) },
			() => {},
			() => Promise.reject(new Error('x')),
			() => clock.t
		);
		await failing.lookup('post', '9');
		clock.t = 5000;
		await failing.confirm();
		expect(failing.stage).toBe('done');
		expect(c.stage).toBe('form');
	});
});
