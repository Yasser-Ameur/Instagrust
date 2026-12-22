import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// The phone rules of the screens this revision owns that a stylesheet or markup can show without a
// browser: the viewport, heights that follow the browser's own bars, touch behaviour, hover only
// where a pointer can hover, the search box's keyboard and the order of the navigation.

const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

const OWNED = [
	'../app.css',
	'../routes/+layout.svelte',
	'../routes/(app)/+page.svelte',
	'../routes/(app)/u/[username]/+page.svelte',
	'../routes/(app)/u/[username]/UserList.svelte',
	'../routes/(app)/p/[id]/+page.svelte',
	'../routes/(app)/search/+page.svelte',
	'../routes/(app)/notifications/+page.svelte',
	'../routes/(app)/new/+page.svelte',
	'../routes/(app)/settings/profile/+page.svelte',
	'./components/PostCard.svelte',
	'./components/PostMedia.svelte',
	'./components/PostGrid.svelte',
	'./components/FollowButton.svelte',
	'./feed/UserRow.svelte',
	'./feed/BackLink.svelte'
];

// Each `:hover` selector with the text of every block it sits in.
function hoverRules(css: string): { selector: string; inside: string[] }[] {
	const out: { selector: string; inside: string[] }[] = [];
	const stack: string[] = [];
	let start = 0;
	for (let i = 0; i < css.length; i++) {
		if (css[i] === '{') {
			const head = css.slice(start, i).trim();
			if (head.includes(':hover')) out.push({ selector: head, inside: [...stack] });
			stack.push(head);
			start = i + 1;
		} else if (css[i] === '}') {
			stack.pop();
			start = i + 1;
		} else if (css[i] === ';') {
			start = i + 1;
		}
	}
	return out;
}

const styleOf = (file: string) =>
	file.endsWith('.css') ? read(file) : (/<style>([\s\S]*?)<\/style>/.exec(read(file))?.[1] ?? '');

const viewportMeta = () =>
	/<meta\s+name="viewport"\s+content="([^"]+)"/.exec(read('../app.html'))?.[1] ?? '';

describe('phone rules in the markup and styles', () => {
	it('gives the photo buttons of the new post page one width when they stack', () => {
		// The row is as wide as its buttons when they fit on one line and as wide as the form when
		// they wrap; each button grows to fill its line, so stacked buttons share the form's width.
		const css = styleOf('../routes/(app)/new/+page.svelte');
		const block = (selector: string) => {
			const start = css.indexOf(`\t${selector} {`);
			return start < 0 ? '' : css.slice(start, css.indexOf('}', start));
		};
		expect(block('.pick')).toMatch(/inline-size:\s*fit-content/);
		expect(block('.pick > :is(label, button)')).toMatch(/flex:\s*1 1 auto/);
	});

	it('lets the page reach under the notch and keeps pinch zoom', () => {
		const viewport = viewportMeta();
		expect(viewport).toContain('viewport-fit=cover');
		expect(viewport).not.toMatch(/user-scalable|maximum-scale/);
	});

	it('asks the browser to keep the layout when the on screen keyboard opens', () => {
		// Browsers that honour it shrink only the visual viewport, so the page keeps its size; the
		// short screen class of the shell holds without it (window_size.ts).
		expect(viewportMeta()).toContain('interactive-widget=resizes-visual');
	});

	// The next line is the same declaration with 100dvh: browsers without dvh keep the first.
	it.each(OWNED)('pairs every 100vh with a 100dvh line after it in %s', (file) => {
		const lines = read(file).split('\n');
		lines.forEach((line, i) => {
			if (!/\b100vh\b/.test(line)) return;
			expect(lines[i + 1]?.trim(), `${file}:${i + 1}`).toBe(
				line.trim().replace(/\b100vh\b/g, '100dvh')
			);
		});
	});

	it('holds the time of a post card in a box that does not move as the time ages', () => {
		// Text that grows at the end of the row would move its own start: a box as wide as any age
		// under a week, its text at the start, keeps both in place.
		const css = styleOf('./components/PostCard.svelte');
		const start = css.indexOf('\ttime {');
		expect(css.slice(start, css.indexOf('}', start))).toContain('min-inline-size: 3.5em;');
	});

	it('keeps post media within the screen less the app chrome, in the shape of the media', () => {
		// The frame narrows, centred, until it fits the height the header and the phone bar leave,
		// so its aspect ratio and its crop stay those of a portrait screen.
		const css = styleOf('./components/PostMedia.svelte');
		const start = css.indexOf('\t.frame {');
		const frame = css.slice(start, css.indexOf('}', start));
		expect(frame).toContain('aspect-ratio: var(--ratio);');
		expect(frame).toContain(
			'max-inline-size: calc((100dvh - var(--chrome-block)) * var(--ratio));'
		);
		expect(frame).toContain('margin-inline: auto;');
		// The post page holds the place of a square frame under the same limit.
		expect(styleOf('../routes/(app)/p/[id]/+page.svelte')).toContain(
			'block-size: calc(min(100vw, var(--column), 100dvh - var(--chrome-block)) + 7.5rem);'
		);
		// The chrome: the sticky header and the phone bar, as the shell lays them out.
		const app = read('../app.css');
		expect(app).toContain('--chrome-block: calc(var(--header-stuck) + var(--bar-stuck));');
		expect(app).toContain('--bar-stuck: calc(var(--tabbar) + env(safe-area-inset-bottom));');
	});

	it.each(OWNED)('styles hover only where the pointer can hover in %s', (file) => {
		for (const rule of hoverRules(styleOf(file))) {
			expect(
				rule.inside.some((h) => /@media[^{]*\(hover:\s*hover\)/.test(h)),
				`${file}: ${rule.selector}`
			).toBe(true);
		}
	});

	it('removes the tap delay and sets the tap highlight in one rule', () => {
		const css = read('../app.css');
		expect(css).toMatch(/touch-action:\s*manipulation/);
		expect(css).toMatch(/-webkit-tap-highlight-color:/);
	});

	it('scrolls a focused field or button clear of the header and of the phone bar', () => {
		const css = read('../app.css');
		expect(css).toMatch(/scroll-padding-block-start:/);
		expect(css).toMatch(
			/@media \(max-width: 767\.98px\)\s*\{\s*html\s*\{[^}]*scroll-padding-block-end:/
		);
	});

	it('keeps a swipe past the last photo inside the strip', () => {
		expect(styleOf('./components/PostMedia.svelte')).toMatch(/overscroll-behavior-x:\s*contain/);
	});

	it('gives the search box the search keyboard and no autocorrection', () => {
		const input =
			/<input\s+id="search-box"[\s\S]*?\/>/.exec(
				read('../routes/(app)/search/+page.svelte')
			)?.[0] ?? '';
		for (const attr of [
			'type="search"',
			'enterkeyhint="search"',
			'inputmode="search"',
			'autocapitalize="none"',
			'autocorrect="off"',
			'spellcheck="false"'
		]) {
			expect(input).toContain(attr);
		}
	});

	it('puts the navigation after the main content, with the skip link first', () => {
		const shell = read('../routes/+layout.svelte');
		const markup = shell.slice(shell.indexOf('</svelte:head>'));
		const skip = markup.indexOf('class="skip"');
		const main = markup.indexOf('<main');
		const nav = markup.indexOf('class="tabs"');
		expect(skip).toBeGreaterThan(-1);
		expect(skip).toBeLessThan(main);
		expect(main).toBeLessThan(nav);
	});
});
