import { createHash } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import { runInNewContext } from 'node:vm';
import {
	externalizeScripts,
	inlineProblems,
	preloadPrologue,
	routePattern
} from './csp-adapter.mjs';

const boot = `{
	const element = document.currentScript.parentElement;
	import("/_app/immutable/entry/start.abc.js").then((kit) => kit.start(element));
}`;

const page = `<!doctype html>
<html><head><link href="/_app/immutable/entry/start.abc.js" rel="modulepreload"></head>
<body><div style="display: contents">
<script>
	${boot}
</script>
</div></body></html>`;

function hash8(text: string): string {
	return createHash('sha256').update(text).digest('hex').slice(0, 8);
}

describe('externalizeScripts', () => {
	it('moves inline boot code into a content hashed file', () => {
		const { html, scripts } = externalizeScripts(page);
		expect(scripts).toHaveLength(1);
		const [script] = scripts;
		expect(script.path).toMatch(/^\/_app\/immutable\/boot\.[0-9a-f]{8}\.js$/);
		expect(script.path).toBe(`/_app/immutable/boot.${hash8(script.body)}.js`);
		expect(script.body).toContain('document.currentScript.parentElement');
		expect(html).toContain(`<script src="${script.path}"></script>`);
		expect(inlineProblems(html)).toEqual([]);
	});

	it('gives different code different files', () => {
		const a = externalizeScripts('<script>a()</script>').scripts[0].path;
		const b = externalizeScripts('<script>b()</script>').scripts[0].path;
		expect(a).not.toBe(b);
	});

	it('handles module scripts and drops a nonce', () => {
		const { html, scripts } = externalizeScripts(
			'<script type="module" nonce="abc">import("/x.js")</script>'
		);
		expect(scripts).toHaveLength(1);
		expect(html).toBe(`<script type="module" src="${scripts[0].path}"></script>`);
	});

	it('externalizes every inline script of a page', () => {
		const { html, scripts } = externalizeScripts('<script>a()</script><p></p><script>b()</script>');
		expect(scripts).toHaveLength(2);
		expect(inlineProblems(html)).toEqual([]);
	});

	it('leaves scripts with src and JSON data blocks alone', () => {
		const html =
			'<script src="/a.js"></script><script type="application/json" data-sveltekit-fetched>{"a":1}</script>';
		expect(externalizeScripts(html)).toEqual({ html, scripts: [] });
	});
});

describe('inlineProblems', () => {
	it('finds inline scripts of any executable type', () => {
		expect(inlineProblems('<script>x()</script>')).toHaveLength(1);
		expect(inlineProblems('<script type="module">x()</script>')).toHaveLength(1);
		expect(inlineProblems('<SCRIPT type="text/javascript">x()</SCRIPT>')).toHaveLength(1);
	});

	it('finds event handler attributes', () => {
		expect(inlineProblems('<img src="a.png" onerror="x()">')).toHaveLength(1);
		expect(inlineProblems('<body onload=x()>')).toHaveLength(1);
	});

	it('accepts a clean page', () => {
		expect(
			inlineProblems('<script src="/a.js"></script><p class="online">one</p><a href="/on">on</a>')
		).toEqual([]);
	});
});

describe('routePattern', () => {
	const matches = (id: string, path: string) => new RegExp(routePattern(id)).test(path);

	it('drops groups and takes one segment for a parameter', () => {
		expect(matches('/(app)', '/')).toBe(true);
		expect(matches('/(app)', '/u')).toBe(false);
		expect(matches('/(app)/u/[username]', '/u/ada')).toBe(true);
		expect(matches('/(app)/u/[username]', '/u/ada/')).toBe(true);
		expect(matches('/(app)/u/[username]', '/u/ada/followers')).toBe(false);
		expect(matches('/(app)/u/[username]/followers', '/u/ada/followers')).toBe(true);
		expect(matches('/(auth)/login', '/login')).toBe(true);
		expect(matches('/(auth)/login', '/loginx')).toBe(false);
	});

	it('matches from the start of the path only', () => {
		expect(matches('/(app)/u/[username]', '/x/u/ada')).toBe(false);
		expect(matches('/(auth)/login', '/a/login')).toBe(false);
	});

	it('takes the other characters of a segment literally', () => {
		expect(matches('/a.b', '/a.b')).toBe(true);
		expect(matches('/a.b', '/axb')).toBe(false);
		expect(matches('/a+', '/a+')).toBe(true);
		expect(matches('/a+', '/aa')).toBe(false);
	});

	it('refuses rest, optional and matched parameters', () => {
		expect(() => routePattern('/a/[...rest]')).toThrow(/cannot be preloaded/);
		expect(() => routePattern('/a/[[opt]]')).toThrow(/cannot be preloaded/);
		expect(() => routePattern('/a/[id=int]')).toThrow(/cannot be preloaded/);
	});
});

describe('preloadPrologue', () => {
	const table = {
		nodes: [
			['/_app/immutable/nodes/0.a.js'],
			['/_app/immutable/nodes/1.b.js', '/_app/immutable/assets/1.c.css'],
			['/_app/immutable/nodes/2.d.js', '/_app/immutable/chunks/e.js']
		],
		routes: [{ id: '/(app)/search', nodes: [0, 2] }]
	};

	function requested(path: string): string[] {
		const hrefs: string[] = [];
		const document = {
			createElement: () => ({}),
			head: { appendChild: (k: { href: string }) => hrefs.push(k.href) }
		};
		runInNewContext(preloadPrologue(table, new Set(['/_app/immutable/nodes/0.a.js'])), {
			document,
			location: { pathname: path }
		});
		return hrefs;
	}

	it('asks for the error page and the route nodes with their files, by full address', () => {
		expect(requested('/search')).toEqual([
			'/_app/immutable/nodes/1.b.js',
			'/_app/immutable/assets/1.c.css',
			'/_app/immutable/nodes/2.d.js',
			'/_app/immutable/chunks/e.js'
		]);
	});

	it('writes the folder every file shares once, not once per file, as every page loads it', () => {
		const source = preloadPrologue(table, new Set());
		expect(source.split('/_app/immutable/').length - 1).toBe(1);
	});
});
