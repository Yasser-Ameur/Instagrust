// SvelteKit writes a page's boot code as an inline <script>. The content security policy of
// DESIGN 4.6 has script-src 'self' without 'unsafe-inline', so a browser would refuse it. This
// adapter wrapper moves every inline script of every page into a content hashed file under
// /_app/immutable/, then fails the build if any page still holds inline script or an event
// handler attribute, or if the fallback page has no boot file.
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const SCRIPT = /<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi;
const HANDLER = /<[a-z][^>]*?\son[a-z]+\s*=/gi;
const EXECUTABLE = new Set(['', 'module', 'text/javascript', 'application/javascript']);
const BOOT_REF = /<script\b[^>]*\ssrc="\/_app\/immutable\/boot\.[0-9a-f]{8}\.js"/;

/**
 * The value of an attribute in a tag's attribute text, or null when absent.
 * @param {string} attrs
 * @param {string} name
 * @returns {string | null}
 */
function attribute(attrs, name) {
	const m = new RegExp(`\\s${name}\\b(?:\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+)))?`, 'i').exec(
		attrs
	);
	if (!m) return null;
	return m[1] ?? m[2] ?? m[3] ?? '';
}

/**
 * @param {string} attrs
 * @returns {boolean}
 */
function isInlineExecutable(attrs) {
	if (attribute(attrs, 'src') !== null) return false;
	const type = (attribute(attrs, 'type') ?? '').trim().toLowerCase();
	return EXECUTABLE.has(type);
}

/**
 * Replaces each inline executable script by a reference to a file named by its content hash.
 * `prologue`, when given, is put before the first such script's code, in the same file.
 * @param {string} html
 * @param {string} [prologue]
 * @returns {{ html: string, scripts: { path: string, body: string }[] }}
 */
export function externalizeScripts(html, prologue = '') {
	/** @type {{ path: string, body: string }[]} */
	const scripts = [];
	const out = html.replace(SCRIPT, (whole, attrs, code) => {
		if (!isInlineExecutable(attrs)) return whole;
		const body = (scripts.length === 0 && prologue ? prologue + '\n' : '') + code.trim() + '\n';
		const hash = createHash('sha256').update(body).digest('hex').slice(0, 8);
		const path = `/_app/immutable/boot.${hash}.js`;
		scripts.push({ path, body });
		const kept = attrs.replace(/\snonce\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, '');
		return `<script${kept} src="${path}"></script>`;
	});
	return { html: out, scripts };
}

const ENTRY = '/_app/immutable/entry/';

/**
 * What kit loads for each node and which nodes each route renders, read from the built app entry:
 * `nodes[n]` is node n's module followed by the files Vite preloads with it, as site paths, and
 * each route lists its layouts and its page. The root layout, node 0, is left out of the routes,
 * since index.html preloads it already.
 * @param {string} app the source of _app/immutable/entry/app.*.js
 * @returns {{ nodes: string[][], routes: { id: string, nodes: number[] }[] }}
 */
export function routeTable(app) {
	const listed = /m\.f=(\[[^\]]*\])/.exec(app)?.[1];
	if (!listed) throw new Error('app entry: no preload list (scripts/csp-adapter.mjs)');
	/** @type {string[]} */
	const files = JSON.parse(listed);
	const site = (/** @type {string} */ f) => new URL(f, 'http://app' + ENTRY).pathname;
	const nodes = [...app.matchAll(/import\(`([^`]+)`\)(?:,__vite__mapDeps\(\[([\d,]*)\]\))?/g)].map(
		(m) => [m[1], ...(m[2] ? m[2].split(',').map((i) => files[Number(i)]) : [])].map(site)
	);
	const routes = [...app.matchAll(/"(\/[^"]*)":\[(\d+)(?:,\[([\d,]*)\])?/g)].map(
		([, id, page, layouts]) => ({
			id,
			nodes: [...(layouts ? layouts.split(',').map(Number) : []), Number(page)]
		})
	);
	if (nodes.length < 2 || routes.length === 0)
		throw new Error('app entry: no nodes or no routes (scripts/csp-adapter.mjs)');
	return { nodes, routes };
}

/**
 * A regular expression, as source, matching the paths of a route id: a group leaves no segment and
 * a parameter takes one segment. Rest, optional and matched parameters are refused, so a route
 * this cannot match fails the build instead of preloading the wrong files.
 * @param {string} id
 * @returns {string}
 */
export function routePattern(id) {
	const parts = id
		.split('/')
		.filter((s) => s !== '' && !/^\(.*\)$/.test(s))
		.map((s) => {
			if (/^\[[a-z_][a-z0-9_]*\]$/i.test(s)) return '[^/]+';
			if (/[[\]()]/.test(s)) throw new Error(`route ${id}: segment ${s} cannot be preloaded`);
			return s.replace(/[.*+?^${}|\\]/g, '\\$&');
		});
	return parts.length === 0 ? '^/$' : `^/${parts.join('/')}/?$`;
}

/**
 * The code the boot file runs first: it asks for the root error page and the nodes of the route
 * in the address bar, with their files, so they load beside the root layout. Kit itself asks for
 * them only after the root layout and the root error page have arrived and run. Files index.html
 * already preloads are skipped. Each request uses the mode Vite's own requests for the same files
 * use (crossorigin), so those find the answer instead of fetching it again.
 * @param {{ nodes: string[][], routes: { id: string, nodes: number[] }[] }} table
 * @param {Set<string>} preloaded
 * @returns {string}
 */
export function preloadPrologue(table, preloaded) {
	/** @type {string[]} */
	const files = [];
	const indexOf = (/** @type {string} */ f) => {
		const at = files.indexOf(f);
		return at >= 0 ? at : files.push(f) - 1;
	};
	const wanted = (/** @type {number[]} */ ids) => [
		...new Set(
			ids
				.flatMap((n) => table.nodes[n])
				.filter((f) => !preloaded.has(f))
				.map(indexOf)
		)
	];
	const error = wanted([1]);
	// Fewer parameters first, so a fixed segment wins over a parameter where both match.
	const routes = [...table.routes]
		.sort((a, b) => (a.id.match(/\[/g)?.length ?? 0) - (b.id.match(/\[/g)?.length ?? 0))
		.map((r) => [routePattern(r.id), wanted(r.nodes).filter((i) => !error.includes(i))]);
	// Every file sits under the same folder, written once: every page loads this file.
	const folder = '/_app/immutable/';
	const names = files.map((f) => {
		if (!f.startsWith(folder)) throw new Error(`boot file: ${f} is not under ${folder}`);
		return f.slice(folder.length);
	});
	return `(function () {
	var p = ${JSON.stringify(folder)};
	var f = ${JSON.stringify(names)};
	var r = ${JSON.stringify(routes)};
	var l = ${JSON.stringify(error)};
	for (var i = 0; i < r.length; i++)
		if (new RegExp(r[i][0]).test(location.pathname)) {
			l = l.concat(r[i][1]);
			break;
		}
	for (var j = 0; j < l.length; j++) {
		var k = document.createElement('link');
		if (/\\.css$/.test(f[l[j]])) {
			k.rel = 'preload';
			k.as = 'style';
		} else k.rel = 'modulepreload';
		k.crossOrigin = '';
		k.href = p + f[l[j]];
		document.head.appendChild(k);
	}
})();`;
}

/**
 * What the content security policy would refuse in a page: inline scripts and handler attributes.
 * @param {string} html
 * @returns {string[]}
 */
export function inlineProblems(html) {
	/** @type {string[]} */
	const problems = [];
	for (const [whole, attrs] of html.matchAll(SCRIPT)) {
		if (isInlineExecutable(attrs)) problems.push(`inline script: ${whole.slice(0, 60)}`);
	}
	const withoutScripts = html.replace(SCRIPT, '');
	for (const [tag] of withoutScripts.matchAll(HANDLER)) {
		problems.push(`event handler attribute: ${tag.slice(0, 60)}`);
	}
	return problems;
}

/**
 * @param {string} dir
 * @returns {string[]}
 */
function htmlFiles(dir) {
	return readdirSync(dir, { recursive: true, encoding: 'utf8' })
		.filter((name) => name.endsWith('.html'))
		.map((name) => join(dir, name));
}

/**
 * Wraps an adapter that writes the site into `pages`, with `fallback` as the single page app
 * entry, and rewrites every page it wrote.
 * @param {import('@sveltejs/kit').Adapter} inner
 * @param {string} pages
 * @param {string} fallback
 * @returns {import('@sveltejs/kit').Adapter}
 */
export function cspSafe(inner, pages, fallback) {
	return {
		...inner,
		async adapt(builder) {
			await inner.adapt(builder);
			const files = htmlFiles(pages);
			const entry = join(pages, '_app', 'immutable', 'entry');
			const appFile = readdirSync(entry).find((f) => /^app\.[^.]+\.js$/.test(f));
			if (!appFile) throw new Error(`no app entry in ${entry} (scripts/csp-adapter.mjs)`);
			const table = routeTable(readFileSync(join(entry, appFile), 'utf8'));
			for (const file of files) {
				const page = readFileSync(file, 'utf8');
				const preloaded = new Set(
					[...page.matchAll(/<link\b[^>]*\shref="([^"]+)"/g)].map((m) => m[1])
				);
				const { html, scripts } = externalizeScripts(page, preloadPrologue(table, preloaded));
				for (const { path, body } of scripts) {
					const target = join(pages, ...path.split('/'));
					mkdirSync(dirname(target), { recursive: true });
					writeFileSync(target, body);
				}
				// The boot file is fetched first: in the body it would wait behind every file the head
				// preloads, and nothing else is asked for until it runs.
				const first = html.indexOf('<link');
				const boot = scripts[0]?.path;
				writeFileSync(
					file,
					boot && first >= 0
						? `${html.slice(0, first)}<link rel="preload" as="script" href="${boot}">\n\t\t${html.slice(first)}`
						: html
				);
			}
			for (const file of files) {
				const problems = inlineProblems(readFileSync(file, 'utf8'));
				if (problems.length > 0) {
					throw new Error(`${file} breaks the content security policy:\n${problems.join('\n')}`);
				}
			}
			if (!BOOT_REF.test(readFileSync(join(pages, fallback), 'utf8'))) {
				throw new Error(`${fallback} references no boot file (scripts/csp-adapter.mjs)`);
			}
		}
	};
}
