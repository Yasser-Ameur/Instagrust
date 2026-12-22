import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import RecoveryKit from './RecoveryKit.svelte';
import {
	keyGroups,
	kitText,
	pickPositions,
	positionLabel,
	readbackCheck
} from '#lib/identity/kit.ts';

const key = '1' + 'ABCDEFGHJKMNPQRSTVWXYZ0123456789'.repeat(2).slice(0, 51);
const codes = Array.from({ length: 10 }, (_, i) => `AB${i}D-EFGH-JKMN`);

describe('recovery key read back', () => {
	it('picks 4 distinct positions inside the key', () => {
		for (let run = 0; run < 200; run++) {
			const positions = pickPositions(52);
			expect(positions).toHaveLength(4);
			expect(new Set(positions).size).toBe(4);
			for (const p of positions) {
				expect(Number.isInteger(p)).toBe(true);
				expect(p).toBeGreaterThanOrEqual(0);
				expect(p).toBeLessThan(52);
			}
			expect([...positions].sort((a, b) => a - b)).toEqual(positions);
		}
	});

	it('picks positions at random, not the same ones each time', () => {
		const seen = new Set<string>();
		for (let run = 0; run < 50; run++) seen.add(pickPositions(52).join(','));
		expect(seen.size).toBeGreaterThan(40);
	});

	it('reaches every position over many draws', () => {
		const hits = new Set<number>();
		for (let run = 0; run < 2000; run++) for (const p of pickPositions(52)) hits.add(p);
		expect(hits.size).toBe(52);
	});

	it('accepts the right characters in any case and with surrounding spaces', () => {
		const positions = [0, 5, 17, 51];
		const answers = positions.map((p) => ` ${key[p].toLowerCase()} `);
		expect(readbackCheck(key, positions, answers)).toEqual({
			ok: true,
			wrong: [false, false, false, false],
			message: ''
		});
	});

	it('refuses a wrong, missing or longer answer without naming the right character', () => {
		const positions = [0, 5, 17, 51];
		const other = key[5] === 'A' ? 'B' : 'A';
		const answers = [key[0], other, '', key[51] + key[51]];
		const result = readbackCheck(key, positions, answers);
		expect(result.ok).toBe(false);
		expect(result.wrong).toEqual([false, true, true, true]);
		expect(result.message).toBe(
			'Some characters do not match the key. Look at the key again and correct them.'
		);
		for (const p of positions) expect(result.message).not.toContain(` ${key[p]} `);
	});

	it('refuses the look alike letters I, L, O and U, which a key never holds', () => {
		for (const letter of ['I', 'l', 'O', 'u']) {
			const result = readbackCheck(key, [0, 1, 2, 3], [letter, key[1], key[2], key[3]]);
			expect(result.ok, letter).toBe(false);
			expect(result.wrong).toEqual([true, false, false, false]);
			expect(result.message).toBe(
				'This key has no letters I, L, O or U. Look at the key again and correct the marked characters.'
			);
		}
	});

	it('labels a position by group and character', () => {
		expect(positionLabel(0)).toBe('Group 1, character 1');
		expect(positionLabel(6)).toBe('Group 2, character 3');
		expect(positionLabel(51)).toBe('Group 13, character 4');
	});

	it('shows the key in groups of 4', () => {
		const groups = keyGroups(key);
		expect(groups).toHaveLength(13);
		expect(groups.join('')).toBe(key);
	});

	it('writes a text file holding the codes, the key and the warnings', () => {
		const text = kitText({ username: 'ada', recoveryCodes: codes, recoveryKey: key });
		for (const code of codes) expect(text).toContain(code);
		expect(text).toContain(keyGroups(key).join(' '));
		expect(text).toContain('ada');
		expect(text).toContain('as sensitive as your password');
		expect(text).toContain('Losing every device and the recovery key loses chat history');
	});
});

describe('recovery kit screen', () => {
	const html = render(RecoveryKit, {
		props: { username: 'ada', recoveryCodes: codes, recoveryKey: key, onconfirmed: () => {} }
	}).body;

	it('shows the 10 recovery codes and the recovery key', () => {
		for (const code of codes) expect(html).toContain(code);
		for (const group of keyGroups(key)) expect(html).toContain(group);
	});

	it('shows the key as an ordered list of 13 numbered groups', () => {
		const list = /<ol class="groups[^"]*"[^>]*>([\s\S]*?)<\/ol>/.exec(html)?.[1] ?? '';
		const items = [...list.matchAll(/<li[^>]*>([\s\S]*?)<\/li>/g)].map((m) => m[1]);
		expect(items).toHaveLength(13);
		keyGroups(key).forEach((group, i) => {
			// What a screen reader reads: the hidden prefix and the group, not the visible number.
			const text = items[i]
				.replace(/<span[^>]*aria-hidden="true"[^>]*>\d+<\/span>/g, '')
				.replace(/<[^>]+>/g, '')
				.replace(/\s+/g, ' ')
				.trim();
			expect(text).toBe(`Group ${i + 1}: ${group}`);
			expect(items[i]).toMatch(new RegExp(`aria-hidden="true"[^>]*>${i + 1}<`));
		});
	});

	it('says in the read back hint that the key has no I, L, O or U', () => {
		expect(html).toContain('This key has no letters I, L, O or U.');
	});

	it('offers copy and download', () => {
		expect(html).toMatch(/<button[^>]*>\s*Copy/);
		expect(html).toMatch(/<button[^>]*>\s*Download/);
	});

	it('asks for 4 characters of the key, each with its own label', () => {
		const inputs = [...html.matchAll(/<input[^>]*id="kit-check-(\d)"[^>]*>/g)];
		expect(inputs).toHaveLength(4);
		for (const [tag, i] of inputs) {
			expect(html).toMatch(
				new RegExp(`<label[^>]*for="kit-check-${i}"[^>]*>[^<]*Group \\d+, character [1-4]`)
			);
			expect(tag).toContain('autocomplete="off"');
			expect(tag).toContain('spellcheck="false"');
			expect(tag).not.toContain(key);
		}
	});

	it('warns in the words of the product requirements', () => {
		expect(html).toContain('as sensitive as your password');
		expect(html).toContain('Losing every device and the recovery key loses chat history');
	});

	it('puts the key in no attribute, so only the text shows it', () => {
		const attributes = [...html.matchAll(/\s[a-z-]+="([^"]*)"/g)].map((m) => m[1]);
		for (const value of attributes) {
			expect(value).not.toContain(key);
			for (const group of keyGroups(key)) expect(value).not.toContain(group);
		}
	});

	it('says when this browser could not keep the identity', () => {
		const unstored = render(RecoveryKit, {
			props: {
				username: 'ada',
				recoveryCodes: codes,
				recoveryKey: key,
				storeFailure: 'quota',
				onconfirmed: () => {}
			}
		}).body;
		expect(unstored).toContain('could not keep your chat identity');
		expect(unstored).toContain('space');
		expect(html).not.toContain('could not keep your chat identity');
	});
});
