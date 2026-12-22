import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { SHORT_CLASS, SHORT_MIN_WIDTH } from '#lib/window_size.ts';

// With the keyboard open on a phone in landscape, the room above the keyboard is 144 to 185 px. A
// form's field and its submit control must then both show, or one scroll of the room's height must
// bring the submit in. Sign up's single column put its submit 510 px below the username; on a short
// screen it lays out in two columns with the submit beside the terms, sign in and profile settings
// put their submit under the first field, the kit's letters share one row and the new post caption
// holds two lines.
//
// Nothing may re-lay out when the keyboard opens. A keyboard that shrinks the layout viewport takes
// height only, so any media query on the height switches as it opens: at 960 x 600 sign in went to
// two columns at 960 x 360. The short screen layout is therefore a class on the root element, which
// the shell sets from the window's size measured when no keyboard can show (window_size.ts).

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const css = read('./forms.css');
const kit = read('../components/RecoveryKit.svelte');
const newPost = read('../../routes/(app)/new/+page.svelte');
const SHORT = `:root.${SHORT_CLASS}`;

// No input may be narrower than this in the short screen layout.
const MIN_INPUT_PX = 100;
// The tokens the layout's widths come from (app.css).
const GUTTER = 16;
const COLUMN_GAP = 16; // --space-4, between the two columns
const ROW_GAP = 8; // --space-2, between the password and its Show button
const SHOW_BUTTON_MAX = 88; // two touch targets; the Show button measures 74 px
const CHECK_GAP = 12; // --space-3, between the kit's four letters

// The declarations of the first rule whose selector holds `selector`.
function rule(source: string, selector: string): string {
	const at = source.indexOf(selector);
	expect(at, selector).toBeGreaterThanOrEqual(0);
	const open = source.indexOf('{', at);
	return source.slice(open + 1, source.indexOf('}', open));
}

describe('forms on a short screen', () => {
	it('take their layout from no media query on the height', () => {
		for (const [name, source] of [
			['forms.css', css],
			['RecoveryKit.svelte', kit],
			['new/+page.svelte', newPost]
		]) {
			expect(source.match(/@media[^{]*height[^{]*/g) ?? [], name).toEqual([]);
		}
	});

	it('take it from the class the shell sets on the root element', () => {
		const shell = read('../../routes/+layout.svelte');
		expect(shell).toMatch(/watchWindowSize\(/);
		expect(shell).toContain('SHORT_CLASS');
		expect(css).toContain(`${SHORT} .auth-signup`);
		expect(kit).toContain(`:global(${SHORT}) .checks`);
		expect(newPost).toContain(`:global(${SHORT}) textarea`);
	});

	it(`keep every input at least ${MIN_INPUT_PX} px wide at the narrowest short window`, () => {
		const column = (SHORT_MIN_WIDTH - 2 * GUTTER - COLUMN_GAP) / 2;
		expect(column - ROW_GAP - SHOW_BUTTON_MAX).toBeGreaterThanOrEqual(MIN_INPUT_PX);
		expect((SHORT_MIN_WIDTH - 2 * GUTTER - 3 * CHECK_GAP) / 4).toBeGreaterThanOrEqual(MIN_INPUT_PX);
	});

	it('close up the spacing between fields, keeping 44 px targets', () => {
		expect(rule(css, `${SHORT} .auth-field`)).toMatch(/margin-block-end:\s*var\(--space-2\)/);
		const short = css.slice(css.indexOf(SHORT));
		expect(short).not.toMatch(/min-block-size/);
	});

	it('lay sign up out in two columns, the submit beside the terms under the birth month', () => {
		expect(rule(css, `${SHORT} .auth-signup {`)).toMatch(
			/grid-template-columns:\s*repeat\(2, minmax\(0, 1fr\)\)/
		);
		expect(rule(css, `${SHORT} .auth-signup {`)).toMatch(
			/'user pass'\s*'birth terms'\s*'birth submit'/
		);
		expect(rule(css, `${SHORT} .auth-signup.invite`)).toMatch(
			/'user pass'\s*'birth invite'\s*'terms submit'/
		);
		expect(rule(css, `${SHORT} .su-birth .auth-row`)).toMatch(/flex-wrap:\s*nowrap/);
		const form = read('./SignupForm.svelte');
		for (const area of ['su-user', 'su-pass', 'su-birth', 'su-invite', 'su-terms', 'su-submit']) {
			expect(form).toContain(area);
		}
		expect(form).toMatch(/class="auth-signup"/);
	});

	it('put the submit of sign in and of profile settings under the first field, beside the second', () => {
		expect(rule(css, `${SHORT} .auth-columns {`)).toMatch(/'first second'\s*'submit second'/);
		const page = read('../../routes/(app)/settings/profile/+page.svelte');
		expect(page).toMatch(/<form class="auth-columns"/);
		expect(read('./LoginForm.svelte')).toMatch(/<form class="auth-columns"/);
	});

	it('hold the new post caption to two lines, so it and Share fit the room of a 568 x 320 phone', () => {
		// The room is 144 px: the caption, its count line, the 8 px gap and the 44 px Share button.
		expect(rule(newPost, `:global(${SHORT}) textarea`)).toMatch(
			/min-block-size:\s*var\(--touch\);[^}]*block-size:\s*calc\(2lh \+ 2 \* var\(--space-2\) \+ 2px\)/
		);
	});

	it('size the new post preview from the window height the shell measured, which no keyboard changes', () => {
		// 60vh follows a keyboard that shrinks the layout: at 740 x 360 the preview went from 216
		// to 97 px as it opened.
		expect(rule(newPost, '.preview {')).toMatch(
			/max-block-size:\s*calc\(var\(--window-height\) \* 0\.6\)/
		);
		expect(rule(newPost, '.preview {')).not.toMatch(/\d(vh|dvh|svh|lvh)\s*;/);
		expect(read('../../routes/+layout.svelte')).toMatch(
			/setProperty\('--window-height', `\$\{height\}px`\)/
		);
	});

	it('put the recovery kit check letters on one row', () => {
		expect(rule(kit, `:global(${SHORT}) .checks`)).toMatch(
			/grid-auto-flow:\s*column;\s*grid-auto-columns:\s*minmax\(0, 1fr\)/
		);
	});
});
