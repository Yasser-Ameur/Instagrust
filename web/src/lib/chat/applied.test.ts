// The list of applied commits and the stored value that carries it with the MLS state.
import { describe, expect, it } from 'vitest';
import { APPLIED_KEPT, Applied, digestOf, packState, unpackState } from './applied.ts';

const bytes = (s: string) => new TextEncoder().encode(s);

describe('the list of applied commits', () => {
	it('keeps the last 64 digests of a group and no more', () => {
		const list = new Applied();
		for (let i = 0; i < APPLIED_KEPT + 10; i++) list.add('g', `d${i}`);
		expect(list.has('g', 'd0')).toBe(false);
		expect(list.has('g', 'd9')).toBe(false);
		expect(list.has('g', 'd10')).toBe(true);
		expect(list.has('g', `d${APPLIED_KEPT + 9}`)).toBe(true);
		expect(list.toJSON().g).toHaveLength(APPLIED_KEPT);
	});

	it('forgets a group the state no longer holds', () => {
		const list = new Applied();
		list.add('gone', 'a');
		list.add('held', 'b');
		list.keepOnly((g) => g === 'held');
		expect(list.has('gone', 'a')).toBe(false);
		expect(list.has('held', 'b')).toBe(true);
	});

	it('travels with the state in one value and comes back whole', () => {
		const list = new Applied();
		list.add('g', 'abc');
		const packed = packState(bytes('the state'), list);
		const back = unpackState(packed);
		expect(new TextDecoder().decode(back.state)).toBe('the state');
		expect(back.applied.has('g', 'abc')).toBe(true);
	});

	it('reads a value saved without the list as an empty list over the same state', () => {
		const back = unpackState(bytes('{"user":"old state"}'));
		expect(new TextDecoder().decode(back.state)).toBe('{"user":"old state"}');
		expect(back.applied.toJSON()).toEqual({});
	});

	it('reads a list it cannot parse as empty, keeping the state', () => {
		const good = packState(bytes('S'), new Applied({ g: ['x'] }));
		const broken = good.slice();
		broken[12] = 0x7e; // inside the JSON
		const back = unpackState(broken);
		expect(new TextDecoder().decode(back.state)).toBe('S');
		expect(back.applied.has('g', 'x')).toBe(false);
	});

	it('digests the same message to the same hex and another to another', async () => {
		expect(await digestOf('a')).toBe(await digestOf('a'));
		expect(await digestOf('a')).not.toBe(await digestOf('b'));
		expect(await digestOf('a')).toMatch(/^[0-9a-f]{64}$/);
	});
});
