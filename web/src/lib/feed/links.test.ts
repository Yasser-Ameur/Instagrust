import { describe, expect, it } from 'vitest';
import {
	goReturnPath,
	isId,
	isUsername,
	listHref,
	loginHref,
	postHref,
	profileHref,
	safeReturnPath,
	searchHref
} from './links.ts';

const ORIGIN = 'https://app.example.org';

describe('url building', () => {
	it('accepts usernames of the users table shape only', () => {
		expect(isUsername('ada')).toBe(true);
		expect(isUsername('a.b_c9')).toBe(true);
		expect(isUsername('x'.repeat(30))).toBe(true);
		expect(isUsername('ab')).toBe(false);
		expect(isUsername('x'.repeat(31))).toBe(false);
		expect(isUsername('ada/../admin')).toBe(false);
		expect(isUsername('ada?x=1')).toBe(false);
		expect(isUsername('ad a')).toBe(false);
		expect(isUsername('<script>')).toBe(false);
		expect(isUsername(42)).toBe(false);
	});

	it('accepts ids of decimal digits only', () => {
		expect(isId('7310000000000001')).toBe(true);
		expect(isId('')).toBe(false);
		expect(isId('12a')).toBe(false);
		expect(isId('../1')).toBe(false);
		expect(isId('1'.repeat(21))).toBe(false);
		expect(isId(7)).toBe(false);
	});

	it('builds profile, list and post paths from valid values and refuses the rest', () => {
		expect(profileHref('ada.lovelace')).toBe('/u/ada.lovelace');
		expect(listHref('ada', 'followers')).toBe('/u/ada/followers');
		expect(listHref('ada', 'following')).toBe('/u/ada/following');
		expect(postHref('7310000000000001')).toBe('/p/7310000000000001');
		expect(profileHref('javascript:alert(1)')).toBeNull();
		expect(profileHref('a/b')).toBeNull();
		expect(listHref('a b', 'followers')).toBeNull();
		expect(postHref('1/../../x')).toBeNull();
	});

	it('encodes the search query', () => {
		expect(searchHref('a&b=c d')).toBe('/search?q=a%26b%3Dc%20d');
		expect(searchHref('')).toBe('/search');
	});
});

describe('return path validation', () => {
	it.each([
		['/u/ada', '/u/ada'],
		['/p/1?x=2#c', '/p/1?x=2#c'],
		['/search?q=ad', '/search?q=ad'],
		['/', '/']
	])('keeps the same origin path %s', (value, expected) => {
		expect(safeReturnPath(value, ORIGIN)).toBe(expected);
	});

	it.each([
		['null', null],
		['empty', ''],
		['an absolute URL', 'https://evil.example/x'],
		['a protocol relative URL', '//evil.example/x'],
		['a backslash host', '/\\evil.example'],
		['a backslash later', '/u\\..\\x'],
		['a javascript URL', 'javascript:alert(1)'],
		['a relative path', 'u/ada'],
		['a tab inside', '/\t/evil.example'],
		['a newline inside', '/u/ada\nx'],
		['the sign in page', '/login?next=/x'],
		['the sign up page', '/signup'],
		['the sign out page', '/logout'],
		['a very long path', '/' + 'a'.repeat(3000)],
		['a dot segment before two slashes', '/.//evil.example'],
		['an encoded dot segment before two slashes', '/%2e//evil.example'],
		['an encoded upper case dot segment', '/%2E//evil.example'],
		['a parent segment before two slashes', '/a/..//evil.example'],
		['an encoded parent segment', '/a/%2e%2e//evil.example'],
		['two dot segments', '/././/evil.example'],
		['a tab between the slashes', '/.\t//evil.example'],
		['a carriage return inside', '/u/ada\rx'],
		['a 10,000 character path', '/' + 'a'.repeat(10_000)]
	])('refuses %s', (_name, value) => {
		expect(safeReturnPath(value, ORIGIN)).toBeNull();
	});

	it.each([
		'/%5c%5cevil.example',
		'/%5C/evil.example',
		'/u/%09/x',
		'/u/%0a/x',
		'/%2f%2fevil.example',
		'/u/ada/../../..//evil.example',
		'/./u/./ada'
	])('never returns a path another origin can be read from, for %s', (value) => {
		const out = safeReturnPath(value, ORIGIN);
		if (out === null) return;
		expect(out.startsWith('/')).toBe(true);
		expect(out.startsWith('//')).toBe(false);
		expect(/[\u0000-\u001f\u007f\\]/.test(out)).toBe(false);
		expect(new URL(out, ORIGIN).origin).toBe(ORIGIN);
	});

	it('builds the sign in link with an encoded return path, or none', () => {
		expect(loginHref('/u/ada?x=1')).toBe('/login?next=%2Fu%2Fada%3Fx%3D1');
		expect(loginHref('/')).toBe('/login');
		expect(loginHref(null)).toBe('/login');
	});

	it('adds ended=1 for a session that ended, after the return path, and nothing otherwise', () => {
		expect(loginHref('/u/ada', true)).toBe('/login?next=%2Fu%2Fada&ended=1');
		expect(loginHref('/', true)).toBe('/login?ended=1');
		expect(loginHref(null, true)).toBe('/login?ended=1');
		expect(loginHref('/u/ada', false)).toBe('/login?next=%2Fu%2Fada');
		expect(loginHref('/u/ada')).toBe('/login?next=%2Fu%2Fada');
	});
});

describe('going back after sign in', () => {
	// A recorded navigation: each path, and whether the router knew it.
	function router(known: (path: string) => boolean, status404 = (_: string) => false) {
		const went: string[] = [];
		let last = '';
		return {
			went,
			go: async (path: string) => {
				went.push(path);
				if (!known(path)) throw new Error('navigation_route_missing');
				last = path;
			},
			notFound: () => status404(last)
		};
	}

	it('goes to the checked return path', async () => {
		const r = router(() => true);
		await goReturnPath('/u/ada', r.go, r.notFound, '/');
		expect(r.went).toEqual(['/u/ada']);
	});

	it('goes home when there is no return path', async () => {
		const r = router(() => true);
		await goReturnPath(null, r.go, r.notFound, '/');
		expect(r.went).toEqual(['/']);
	});

	it('goes home when the router has no route for the path', async () => {
		const r = router((p) => p === '/');
		await goReturnPath('/@evil.example', r.go, r.notFound, '/');
		expect(r.went).toEqual(['/@evil.example', '/']);
	});

	it('goes home when the path ends on a page not found', async () => {
		const r = router(
			() => true,
			(p) => p === '/nowhere'
		);
		await goReturnPath('/nowhere', r.go, r.notFound, '/');
		expect(r.went).toEqual(['/nowhere', '/']);
	});
});
