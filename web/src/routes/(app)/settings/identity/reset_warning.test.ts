// The identity reset says before anything else that history is lost (DESIGN 4.10.2): the warning is the whole first screen, with no field or step up under it, and
// the kit at the end has the recovery key and leaves the codes as they are.
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import ResetFlow from './ResetFlow.svelte';
import RecoveryKit from '#lib/components/RecoveryKit.svelte';
import { CODES_KEPT } from '#lib/identity/kit.ts';
import { HISTORY_LOSS, RESET_EFFECTS } from './words.ts';

const props = {
	young: true,
	offer: { password: true, passkey: true },
	onreset: async () => {}
};

describe('the identity reset flow', () => {
	it('opens on the history loss warning and nothing else', () => {
		const html = render(ResetFlow, { props }).body;
		expect(html).toContain(HISTORY_LOSS);
		expect(html).toContain(RESET_EFFECTS);
		expect(html).not.toMatch(/<input/);
		expect(html).not.toContain('Confirm it is you');
		expect(html).not.toContain('Recovery key');
		expect(html).toMatch(/<button[^>]*>\s*I understand, continue\s*<\/button>/);
	});

	it('says plainly that lost devices and a lost recovery key lose the history', () => {
		expect(HISTORY_LOSS).toMatch(/every device/i);
		expect(HISTORY_LOSS).toMatch(/recovery key/i);
		expect(HISTORY_LOSS).toMatch(/history/i);
		expect(HISTORY_LOSS).toMatch(/lost for good|cannot be/i);
		// No dash as sentence punctuation in what the user reads.
		for (const text of [HISTORY_LOSS, RESET_EFFECTS, CODES_KEPT])
			expect(text).not.toMatch(/ [-–—] /);
	});

	it('puts the warning before the way out and the way on', () => {
		const html = render(ResetFlow, { props }).body;
		expect(html.indexOf(HISTORY_LOSS)).toBeLessThan(html.indexOf('I understand, continue'));
	});
});

describe('the recovery kit of a reset or a rotation', () => {
	const key = '1' + 'ABCDEFGHJKMNPQRSTVWXYZ0123456789'.repeat(2).slice(0, 51);

	it('shows the key and says the codes stay as they were, with no codes list', () => {
		const html = render(RecoveryKit, {
			props: {
				username: 'ana',
				recoveryCodes: [],
				recoveryKey: key,
				codesKept: true,
				onconfirmed: () => {}
			}
		}).body;
		expect(html).toContain('Recovery key');
		expect(html).toContain(CODES_KEPT);
		expect(html).not.toMatch(/<h2[^>]*>Recovery codes<\/h2>/);
		expect(html).not.toMatch(/class="codes"/);
	});

	it('does not say so on the kit of a sign up', () => {
		const html = render(RecoveryKit, {
			props: {
				username: 'ana',
				recoveryCodes: ['AB0D-EFGH-JKMN'],
				recoveryKey: key,
				onconfirmed: () => {}
			}
		}).body;
		expect(html).not.toContain(CODES_KEPT);
	});
});
