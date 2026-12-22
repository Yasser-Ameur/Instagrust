// The device list's markup, server rendered: every state, a long and a hostile name kept in
// <bdi>, rows with the same lines whatever their state, a removal dialog that says what is lost,
// and no {@html} and no dash as sentence punctuation in anything the user reads.
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import DeviceRows from './DeviceRows.svelte';
import RevokeDialog from './RevokeDialog.svelte';
import type { DeviceRow, ListView } from './devices.ts';
import { DEVICES_TEXT } from './words.ts';

const row = (id: string, extra: Partial<DeviceRow> = {}): DeviceRow => ({
	id,
	name: `Phone ${id}`,
	own: false,
	state: 'active',
	stateWords: 'Active',
	added: 'Added today',
	confirmed: 'Confirmed for 9 more days',
	...extra
});

const view = (extra: Partial<ListView> = {}): ListView => ({
	status: 'ready',
	rows: [],
	said: '',
	failed: false,
	locked: false,
	removedAny: false,
	...extra
});

const show = (v: ListView) =>
	render(DeviceRows, { props: { view: v, onremove: () => {}, onretry: () => {} } }).body;

describe('the device list states', () => {
	it('loading says so in a status region that is always there', () => {
		const html = show(view({ status: 'loading' }));
		expect(html).toContain(DEVICES_TEXT.loading);
		expect(html).toContain('role="status"');
		expect(html).not.toContain('<ul');
	});

	it('empty says there is no device, with no list and no retry', () => {
		const html = show(view());
		expect(html).toContain(DEVICES_TEXT.empty);
		expect(html).not.toContain('<ul');
		expect(html).not.toContain(DEVICES_TEXT.retry);
	});

	it('an error says so and offers a retry', () => {
		const html = show(view({ status: 'error', failed: true }));
		expect(html).toContain(DEVICES_TEXT.failed);
		expect(html).toContain(DEVICES_TEXT.retry);
	});

	it('one device shows its lines and a remove button named for it', () => {
		const html = show(view({ rows: [row('1', { own: true, name: 'Firefox on Linux' })] }));
		expect(html).toContain('<bdi>Firefox on Linux</bdi>');
		expect(html).toContain(DEVICES_TEXT.thisBrowser);
		expect(html).toContain('aria-label="Remove Firefox on Linux"');
		expect(html.match(/<li/g)).toHaveLength(1);
	});

	it('many devices make many rows in the order given', () => {
		const html = show(view({ rows: ['1', '2', '3', '4', '5'].map((id) => row(id)) }));
		expect(html.match(/<li/g)).toHaveLength(5);
		expect(html.indexOf('Phone 1')).toBeLessThan(html.indexOf('Phone 5'));
	});

	it('a long or hostile name is text inside <bdi>, never markup', () => {
		const name = `${'Wide'.repeat(40)} <img src=x onerror=alert(1)> ‮`;
		const html = show(view({ rows: [row('1', { name })] }));
		expect(html).not.toContain('<img');
		expect(html).toContain('&lt;img');
		expect(html).toMatch(/<bdi>Wide/);
	});

	it('a removed row keeps its lines and swaps the button for a word in the same area', () => {
		const active = show(view({ rows: [row('1')] }));
		const gone = show(
			view({
				rows: [row('1', { state: 'removed', stateWords: 'Removed', confirmed: 'Signed out' })]
			})
		);
		for (const html of [active, gone]) {
			expect(html.match(/class="[^"]*\bact\b/g)).toHaveLength(1);
			expect(html.match(/<p class="[^"]*meta/g)).toHaveLength(3);
		}
		expect(gone).not.toContain('<button');
		expect(gone).toContain(`>${DEVICES_TEXT.removed}</span>`);
	});

	it('marks the remove buttons disabled while the list holds still', () => {
		const html = show(view({ rows: [row('1')], locked: true }));
		expect(html).toContain('aria-disabled="true"');
	});
});

describe('the removal dialog', () => {
	const offer = { password: true, passkey: false };
	const dialog = (r: DeviceRow) =>
		render(RevokeDialog, {
			props: { row: r, offer, onconfirm: async () => {}, onclose: () => {} }
		}).body;

	it('says what is lost when another device is removed, and asks for the step up', () => {
		const html = dialog(row('2', { name: 'Old phone' }));
		expect(html).toContain(DEVICES_TEXT.removeTitle);
		expect(html).toContain('<bdi>Old phone</bdi>');
		expect(html).toContain(DEVICES_TEXT.removeOther);
		expect(html).toContain('Confirm with password');
		expect(DEVICES_TEXT.removeOther).toMatch(/signed out/);
		expect(DEVICES_TEXT.removeOther).toMatch(/stored on it stay there/);
		expect(DEVICES_TEXT.removeOther).toMatch(/recovery key/);
	});

	it('says you are signed out when this browser is removed, with no password field', () => {
		const html = dialog(row('1', { own: true }));
		expect(html).toContain(DEVICES_TEXT.removeOwn);
		expect(html).toContain(DEVICES_TEXT.keep);
		expect(html).toContain(DEVICES_TEXT.removeConfirm);
		expect(html).not.toContain('type="password"');
	});
});

describe('house rules for the sources', () => {
	const dir = join(__dirname);
	const files = readdirSync(dir).filter((f) => /\.(svelte|ts)$/.test(f) && !f.endsWith('.test.ts'));

	it('uses no {@html}', () => {
		for (const f of files) expect(readFileSync(join(dir, f), 'utf8'), f).not.toContain('{@html');
	});

	it('writes no dash as sentence punctuation in what the user reads', () => {
		for (const text of Object.values(DEVICES_TEXT)) expect(text).not.toMatch(/[–—]| - /);
	});
});

describe('ids in the page', () => {
	it('a dialog and the rotation step up on one page share no id', async () => {
		const { default: StepUp } = await import('../security/StepUp.svelte');
		const offer = { password: true, passkey: false, none: false } as never;
		const page = render(StepUp, {
			props: { offer, idBase: 'rotate', onconfirm: async () => {} }
		}).body;
		const dialog = render(RevokeDialog, {
			props: {
				row: row('1'),
				offer,
				onconfirm: async () => {},
				onclose: () => {}
			}
		}).body;
		const ids = [...(page + dialog).matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]);
		expect(ids.length).toBeGreaterThan(4);
		expect(new Set(ids).size).toBe(ids.length);
	});
});

// No browser DOM is available to the tests (no jsdom, no Playwright among the dev dependencies),
// so the glue of a tap on Remove is held to one line on each side, and the markup test pins both:
// the row's button calls the page's handler with its row and nothing else, and the page's handler
// opens the dialog only with what `askToRemove` (which the list's lock decides) returns.
describe('the glue of a tap on Remove', () => {
	const read = (f: string) => readFileSync(join(__dirname, f), 'utf8');

	it('is one call in the row: the button hands its row to the page and decides nothing', () => {
		const rows = read('DeviceRows.svelte');
		expect(rows.match(/onclick=/g)).toHaveLength(2);
		expect(rows).toContain('onclick={() => onremove(row)}');
		expect(rows).not.toContain('tapRemove');
		expect(rows).not.toContain('preventDefault');
	});

	it('is one line on the page: the dialog opens with what askToRemove returns, else stays', () => {
		const page = read('+page.svelte');
		expect(page).toContain('<DeviceRows {view} onremove={ask} onretry={refresh} />');
		expect(page).toMatch(
			/function ask\(row: DeviceRow\): void \{\s*asking = askToRemove\(list, row\) \?\? asking;\s*\}/
		);
	});

	it('renders one Remove button per live row, marked aria-disabled while the list is locked', () => {
		for (const locked of [false, true]) {
			const html = show(view({ rows: [row('1'), row('2', { state: 'removed' })], locked }));
			expect(html.match(/class="remove[ "]/g)).toHaveLength(1);
			expect(html.includes('aria-disabled="true"')).toBe(locked);
		}
	});
});
