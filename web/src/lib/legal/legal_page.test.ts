import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';

let slug = 'terms';
// What GET /meta answers. A test that sets this to null renders the page as a visit would before
// the server answers, or when it never does.
let answer: unknown = 'fixture';
vi.mock('#lib/meta.ts', async () => {
	const { legalMeta } = await import('../../../test/fixtures/legal_meta.ts');
	return {
		keptMeta: () => (answer === 'fixture' ? legalMeta() : null),
		loadMeta: () => Promise.resolve(answer === 'fixture' ? legalMeta() : null),
		refreshMeta: () => Promise.resolve(answer === 'fixture' ? legalMeta() : null)
	};
});

vi.mock('$app/state', () => ({
	page: {
		get params() {
			return { page: slug };
		},
		url: new URL('http://localhost/legal/terms')
	}
}));

const { default: Page } = await import('../../routes/legal/[page]/+page.svelte');
const { footerLinks } = await import('../footer-links.ts');
const { TERMS_FEED_HREF } = await import('../feed/modes.ts');

const html = (name: string) => {
	slug = name;
	// The server render leaves hydration markers between nodes; the page as a person gets it has none.
	return render(Page, { props: {} }).body.replace(/<!--.*?-->/g, '');
};

describe('the legal pages', () => {
	it.each(['terms', 'privacy', 'imprint', 'contact'])('%s renders its file as a page', (name) => {
		const body = html(name);
		expect(body).toMatch(/<h1[^>]*>/);
		// No page needs the operator to edit a file: their details come from the server.
		expect(body).not.toContain('Operator placeholder');
		expect(body).not.toContain('TODO(owner)');
		expect(body).not.toContain('{{');
	});

	it.each(['imprint', 'contact'])(
		'%s shows the operator details block, loading until /meta answers',
		(name) => {
			answer = null;
			const body = html(name);
			answer = 'fixture';
			expect(body).toContain('Operator details');
			expect(body).toContain('Loading the operator');
		}
	);

	it.each(['terms', 'privacy'])(
		'%s shows its title and says it is loading, with no figure',
		(name) => {
			answer = null;
			const body = html(name);
			answer = 'fixture';
			expect(body).toMatch(/<h1[^>]*>/);
			expect(body).toContain('Loading this page.');
			expect(body).not.toContain('{{');
		}
	);

	it.each(['terms', 'privacy'])(
		'%s shows the operator details block once the server answers',
		(name) => {
			const body = html(name);
			expect(body).toContain('Operator details');
			expect(body).toContain('Example Association');
		}
	);

	it.each(['terms', 'privacy', 'imprint', 'contact'])('%s never skips a heading level', (name) => {
		const levels = [...html(name).matchAll(/<h([1-6])[\s>]/g)].map((m) => Number(m[1]));
		expect(levels[0]).toBe(1);
		levels.forEach((level, i) => {
			if (i > 0) expect(level, `${name} heading ${i}`).toBeLessThanOrEqual(levels[i - 1] + 1);
		});
	});

	it('the terms say this project is not affiliated with Instagram or Meta, exactly', () => {
		expect(html('terms')).toContain(
			`${__PRODUCT_NAME__} is an independent open source project, not affiliated with, endorsed by or sponsored by Instagram or Meta Platforms, Inc.`
		);
	});

	it('the terms have the section the feed screens link to, with that id', () => {
		const body = html('terms');
		expect(TERMS_FEED_HREF).toBe('/legal/terms#feed-modes');
		expect(body).toMatch(/<h2 id="feed-modes"[^>]*>\s*How feeds work\s*<\/h2>/);
		expect(body).toContain('Newest first');
	});

	it('the contact page links the report form', () => {
		expect(html('contact')).toMatch(/<a href="\/report"[^>]*>report form<\/a>/);
	});

	it('an unknown page says so and shows no file', () => {
		for (const name of ['nope', '..%2Fterms', 'README', '__proto__', 'constructor']) {
			const body = html(name);
			expect(body).toContain('This page does not exist.');
			expect(body).not.toContain('Operator placeholder');
		}
	});

	it('shows no raw html element made from the files', () => {
		const body = html('terms');
		expect(body).not.toMatch(/<script|<img|onerror/i);
	});
});

describe('the footer', () => {
	it('links the four legal pages and the report form', () => {
		expect(footerLinks).toEqual([
			{ href: '/legal/terms', label: 'Terms' },
			{ href: '/legal/privacy', label: 'Privacy' },
			{ href: '/legal/imprint', label: 'Imprint' },
			{ href: '/legal/contact', label: 'Contact' },
			{ href: '/report', label: 'Report illegal content' }
		]);
	});
});
