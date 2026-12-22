// The checks every build output must pass: what the content security policy of DESIGN 4.6 allows,
// that each script reference resolves, and that the service worker precaches the page with the
// boot file it references. Run on a fresh build of the current config (build_config.test.ts) and
// on the production folder web/build (production_build.test.ts).
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { runInNewContext } from 'node:vm';
import { describe, expect, it } from 'vitest';
import { inlineProblems } from '../scripts/csp-adapter.mjs';
import { startWorker } from '../src/lib/sw/worker.ts';
import { ORIGIN, dispatch, fakeScope } from './fake-worker.ts';

// Registers the checks under `name` for the output folder `folder()` gives once the tests run.
export function describeBuild(name: string, folder: () => string): void {
	describe(name, () => {
		const walk = (dir: string) =>
			readdirSync(dir, { recursive: true, encoding: 'utf8' }).map((f) => join(dir, f));
		const sitePath = (file: string) => '/' + relative(folder(), file).split(sep).join('/');
		const fileOf = (path: string) => join(folder(), ...path.split('/').filter(Boolean));
		const htmlFiles = () => walk(folder()).filter((f) => f.endsWith('.html'));
		it('has no inline script and no event handler attribute in any page', () => {
			expect(htmlFiles().length).toBeGreaterThan(0);
			for (const file of htmlFiles()) {
				expect(inlineProblems(readFileSync(file, 'utf8')), sitePath(file)).toEqual([]);
			}
		});

		it('paints the header row from index.html before any script runs', () => {
			const index = readFileSync(join(folder(), 'index.html'), 'utf8');
			const shell = /<header class="boot" id="boot" aria-hidden="true">([\s\S]*?)<\/header>/.exec(
				index
			)?.[1];
			expect(shell, 'boot shell').toBeDefined();
			expect(shell).toMatch(/<svg class="boot-mark"/);
			expect(index.indexOf('id="boot"')).toBeLessThan(
				index.indexOf('<script src="/_app/immutable/boot.')
			);
		});

		it('keeps every route within its budget of files loaded before it renders', () => {
			// Kit loads a route's root layout, layouts and page with the files Vite lists to preload
			// for each; every one is a request before the route's content can show. A new chunk or
			// style sheet on that path needs a deliberate change of test/route_budget.json.
			const entry = join(folder(), '_app', 'immutable', 'entry');
			const appFile = readdirSync(entry).find((f) => f.startsWith('app.'));
			expect(appFile, 'app entry').toBeDefined();
			const app = readFileSync(join(entry, appFile!), 'utf8');
			const listed = /m\.f=(\[[^\]]*\])/.exec(app)?.[1];
			expect(listed, 'preload list').toBeDefined();
			const files: string[] = JSON.parse(listed!);
			const nodes = [
				...app.matchAll(/import\(`([^`]+)`\)(?:,__vite__mapDeps\(\[([\d,]*)\]\))?/g)
			].map((m) => [m[1], ...(m[2] ? m[2].split(',').map((i) => files[Number(i)]) : [])]);
			const routes = [...app.matchAll(/"(\/[^"]*)":\[(\d+)(?:,\[([\d,]*)\])?/g)];
			const counts: Record<string, { js: number; css: number }> = {};
			for (const [, id, page, layouts] of routes) {
				const ids = [0, ...(layouts ? layouts.split(',').map(Number) : []), Number(page)];
				const loaded = [...new Set(ids.flatMap((n) => nodes[n]))];
				counts[id] = {
					js: loaded.filter((f) => f.endsWith('.js')).length,
					css: loaded.filter((f) => f.endsWith('.css')).length
				};
			}
			const budget = JSON.parse(
				readFileSync(new URL('./route_budget.json', import.meta.url), 'utf8')
			);
			expect(counts).toEqual(budget);
		});

		it('fetches the boot file first and requests the route nodes before the kit starts', () => {
			// Kit asks for the route's layout and page only once the root layout and the root error
			// page have arrived and run. The boot file is fetched before every other file, and it asks
			// for the root error page and the nodes of the route in the address bar as it starts, so
			// all of them travel beside the root layout instead of after it.
			const index = readFileSync(join(folder(), 'index.html'), 'utf8');
			const bootPath = /<script src="(\/_app\/immutable\/boot\.[0-9a-f]{8}\.js)"/.exec(index)?.[1];
			expect(bootPath, 'boot file').toBeDefined();
			const links = [...index.matchAll(/<link\b[^>]*>/g)].map((m) => m[0]);
			expect(links[0]).toBe(`<link rel="preload" as="script" href="${bootPath}">`);
			const inHead = new Set(
				links.map((l) => /\shref="([^"]+)"/.exec(l)?.[1]).filter((h) => h !== undefined)
			);

			const entry = join(folder(), '_app', 'immutable', 'entry');
			const app = readFileSync(
				join(
					entry,
					readdirSync(entry).find((f) => f.startsWith('app.'))!
				),
				'utf8'
			);
			// What each node needs, read without the adapter's parse of the app entry: the node's
			// built file and every chunk it imports statically, followed import by import through
			// the built files. Its style sheets have no other record in the output than the app
			// entry's preload list, so those alone come from there.
			const files: string[] = JSON.parse(/m\.f=(\[[^\]]*\])/.exec(app)![1]);
			const abs = (f: string) => new URL(f, 'http://x/_app/immutable/entry/').pathname;
			const styles = [
				...app.matchAll(/import\(`([^`]+)`\)(?:,__vite__mapDeps\(\[([\d,]*)\]\))?/g)
			].map((m) =>
				(m[2] ? m[2].split(',').map((i) => abs(files[Number(i)])) : []).filter((f) =>
					f.endsWith('.css')
				)
			);
			const nodeDir = join(folder(), '_app', 'immutable', 'nodes');
			const statics = (path: string, seen: Set<string>): Set<string> => {
				if (seen.has(path)) return seen;
				seen.add(path);
				const code = readFileSync(fileOf(path), 'utf8');
				for (const [, to] of code.matchAll(/(?:from|import)\s*"(\.{1,2}\/[^"]+\.js)"/g))
					statics(new URL(to, `http://x${path}`).pathname, seen);
				return seen;
			};
			const nodeFiles = readdirSync(nodeDir).filter((f) => f.endsWith('.js'));
			const nodes = nodeFiles.map((_, n) => {
				const file = nodeFiles.find((f) => f.startsWith(`${n}.`));
				return [...statics(`/_app/immutable/nodes/${file}`, new Set()), ...(styles[n] ?? [])];
			});
			// The routes and the nodes each renders, from the route table kit generated before
			// bundling, not from the bundled entry.
			const generated = readFileSync(
				new URL('../.svelte-kit/generated/build/client-optimized/app.js', import.meta.url),
				'utf8'
			);
			const dictionary: Record<string, [number, number[]?]> = JSON.parse(
				/export const dictionary = (\{[\s\S]*?\});/.exec(generated)![1]
			);
			const routes = Object.entries(dictionary).map(
				([id, [page, layouts]]) => [id, id, String(page), layouts?.join(',')] as const
			);
			expect(routes.length).toBeGreaterThan(0);

			const boot = readFileSync(fileOf(bootPath!), 'utf8').replace(/\bimport\(/g, '__import(');
			const requested = (pathname: string) => {
				const added: string[] = [];
				const el = () => ({}) as Record<string, string>;
				// Vite asks for the same files with crossorigin set; a request in another mode would
				// not be reused, and the file would travel twice.
				const add = (l: Record<string, string>) =>
					void added.push(
						`${l.rel} ${l.as ?? ''} ${l.crossOrigin === '' ? 'cors' : 'no-cors'} ${l.href}`
					);
				const head = { appendChild: add, append: add };
				runInNewContext(boot, {
					document: { head, createElement: el, currentScript: { parentElement: {} } },
					location: { pathname },
					navigator: {},
					addEventListener: () => {},
					__import: () => new Promise(() => {})
				});
				return added;
			};
			const want = (ids: number[]) =>
				[...new Set(ids.flatMap((n) => nodes[n]))]
					.filter((f) => !inHead.has(f))
					.map((f) => (f.endsWith('.css') ? `preload style cors ${f}` : `modulepreload  cors ${f}`))
					.sort();
			// The addresses of each route, written out here rather than derived the way the adapter
			// derives its patterns, so a wrong pattern cannot agree with itself. A new route fails the
			// first expectation until it gets its addresses.
			const ADDRESSES: Record<string, string[]> = {
				'/(app)': ['/'],
				'/(auth)/login': ['/login', '/login/'],
				'/(auth)/logout': ['/logout'],
				'/(auth)/signup': ['/signup'],
				'/(auth)/passkey': ['/passkey', '/passkey/'],
				'/(auth)/passkey/signup': ['/passkey/signup'],
				'/(auth)/recover': ['/recover'],
				'/report': ['/report', '/report/'],
				'/legal/[page]': ['/legal/terms', '/legal/terms/'],
				'/notices/[id]': ['/notices/123', '/notices/123/'],
				'/(app)/chat': ['/chat', '/chat/'],
				'/(app)/chat/[id]': ['/chat/123', '/chat/123/'],
				'/(app)/chat/[id]/members': ['/chat/123/members', '/chat/123/members/'],
				'/(app)/chat/new': ['/chat/new', '/chat/new/'],
				'/(app)/chat/new/group': ['/chat/new/group', '/chat/new/group/'],
				'/(app)/mod': ['/mod', '/mod/'],
				'/(app)/mod/audit': ['/mod/audit', '/mod/audit/'],
				'/(app)/mod/report/[id]': ['/mod/report/123', '/mod/report/123/'],
				'/(app)/new': ['/new'],
				'/(app)/new/capture': ['/new/capture', '/new/capture/'],
				'/(app)/notifications': ['/notifications'],
				'/(app)/p/[id]': ['/p/123', '/p/a.b'],
				'/(app)/reels': ['/reels', '/reels/'],
				'/(app)/search': ['/search'],
				'/(app)/settings/blocks': ['/settings/blocks', '/settings/blocks/'],
				'/(app)/settings/mutes': ['/settings/mutes', '/settings/mutes/'],
				'/(app)/settings/privacy': ['/settings/privacy', '/settings/privacy/'],
				'/(app)/settings/statements': ['/settings/statements', '/settings/statements/'],
				'/(app)/settings/profile': ['/settings/profile'],
				'/(app)/settings/devices': ['/settings/devices', '/settings/devices/'],
				'/(app)/settings/backup': ['/settings/backup', '/settings/backup/'],
				'/(app)/link-device': ['/link-device', '/link-device/'],
				'/(app)/settings/identity': ['/settings/identity', '/settings/identity/'],
				'/(app)/settings/security': ['/settings/security', '/settings/security/'],
				'/(app)/settings/export': ['/settings/export', '/settings/export/'],
				'/(app)/settings/delete': ['/settings/delete', '/settings/delete/'],
				'/pending': ['/pending', '/pending/'],
				'/(app)/instants': ['/instants', '/instants/'],
				'/(app)/instants/[id]': ['/instants/123', '/instants/123/'],
				'/(app)/instants/archive': ['/instants/archive', '/instants/archive/'],
				'/(app)/instants/archive/[id]': ['/instants/archive/123', '/instants/archive/123/'],
				'/(app)/instants/send': ['/instants/send', '/instants/send/'],
				'/(app)/settings/instants': ['/settings/instants', '/settings/instants/'],
				'/(app)/stories': ['/stories', '/stories/'],
				'/(app)/stories/[id]': ['/stories/123', '/stories/123/'],
				'/(app)/u/[username]': ['/u/ada', '/u/ada/'],
				'/(app)/u/[username]/followers': ['/u/ada/followers'],
				'/(app)/u/[username]/following': ['/u/ada/following']
			};
			expect(routes.map((r) => r[1]).sort()).toEqual(Object.keys(ADDRESSES).sort());
			for (const [, id, page, layouts] of routes) {
				const ids = [1, ...(layouts ? layouts.split(',').map(Number) : []), Number(page)];
				for (const address of ADDRESSES[id])
					expect(requested(address).sort(), `${id} ${address}`).toEqual(want(ids));
			}
			// Addresses no route has: a deeper or a shifted path gets the root error page only.
			for (const address of ['/x/u/ada', '/u/ada/followers/x', '/newx', '/settings', '/p'])
				expect(requested(address).sort(), address).toEqual(want([1]));
			// An address no route matches still gets the root error page, which renders it.
			expect(requested('/no/such/page/here').sort()).toEqual(want([1]));

			// The video player and hls.js are built apart (named media-) and none of these pages, nor
			// the root layout every page loads, lists them to fetch before it renders.
			const chunks = readdirSync(join(folder(), '_app', 'immutable', 'chunks'));
			const player = chunks.filter((f) => /^media-.+\.js$/.test(f));
			expect(player.length, 'player chunks').toBeGreaterThanOrEqual(2);
			// The player's import preloads its style sheet and none of its code: a code preload that
			// failed offline would stay failed, and no later import could recover in place.
			const imports = chunks.flatMap((f) => {
				const text = readFileSync(join(folder(), '_app', 'immutable', 'chunks', f), 'utf8');
				const listed = /m\.f=\[([^\]]*)\]/.exec(text)?.[1].split(',') ?? [];
				return [
					...text.matchAll(/import\(`\.\/media-[\w-]+\.js`\),__vite__mapDeps\(\[([\d,]*)\]/g)
				].map((m) => m[1].split(',').map((i) => listed[Number(i)]));
			});
			expect(imports.length, 'player imports').toBeGreaterThanOrEqual(1);
			for (const deps of imports) {
				expect(
					deps.some((d) => d.endsWith('.css"')),
					String(deps)
				).toBe(true);
				expect(
					deps.filter((d) => d.endsWith('.js"')),
					String(deps)
				).toEqual([]);
			}
			const PLAYERLESS = ['/(app)', '/(app)/p/[id]', '/(auth)/login', '/(app)/u/[username]'];
			for (const [, id, page, layouts] of routes.filter((r) => PLAYERLESS.includes(r[1]))) {
				const ids = [1, ...(layouts ? layouts.split(',').map(Number) : []), Number(page)];
				const fetched = [...want(ids), ...ADDRESSES[id].flatMap(requested)];
				expect(
					fetched.filter((f) => f.includes('/chunks/media-')),
					id
				).toEqual([]);
			}
		});

		it('references a content hashed boot file from index.html', () => {
			const index = readFileSync(join(folder(), 'index.html'), 'utf8');
			expect(index).toMatch(/<script src="\/_app\/immutable\/boot\.[0-9a-f]{8}\.js"><\/script>/);
		});

		it('resolves every script reference and every import of the boot files to a built file', () => {
			for (const file of htmlFiles()) {
				const html = readFileSync(file, 'utf8');
				for (const [, src] of html.matchAll(/<script\b[^>]*\ssrc="([^"]+)"/g)) {
					expect(existsSync(fileOf(src)), `${sitePath(file)} -> ${src}`).toBe(true);
					if (!/\/boot\.[0-9a-f]{8}\.js$/.test(src)) continue;
					const boot = readFileSync(fileOf(src), 'utf8');
					const imports = [...boot.matchAll(/import\(\s*["']([^"']+)["']\s*\)/g)].map((m) => m[1]);
					expect(imports.length, src).toBeGreaterThan(0);
					for (const target of imports) {
						expect(existsSync(fileOf(target)), `${src} imports ${target}`).toBe(true);
					}
				}
			}
		});

		it('lets the service worker precache index.html with its boot file', async () => {
			const files = walk(folder()).filter((f) => statSync(f).isFile());
			const paths = files.map(sitePath);
			const build = paths.filter(
				(p) => p.startsWith('/_app/immutable/') && !p.startsWith('/_app/immutable/boot.')
			);
			const assets = paths.filter((p) => !p.startsWith('/_app/') && p.endsWith('.svg'));
			const w = fakeScope((req) => {
				const path = new URL(req.url).pathname;
				const file = fileOf(path === '/' ? '/index.html' : path);
				return existsSync(file)
					? new Response(readFileSync(file))
					: new Response('missing', { status: 404 });
			});
			startWorker(w.scope, { version: 'test', build, files: assets });
			await dispatch(w.listeners.install);
			const cache = w.caches.named.get('shell-test');
			const index = readFileSync(join(folder(), 'index.html'), 'utf8');
			const boot = /src="(\/_app\/immutable\/boot\.[0-9a-f]{8}\.js)"/.exec(index)?.[1];
			expect(boot).toBeDefined();
			expect(cache?.store.has(ORIGIN + '/')).toBe(true);
			expect(cache?.store.has(ORIGIN + boot)).toBe(true);
			for (const r of w.requests) expect(r.cache).toBe('reload');
			// Installing the app does not download the video player or hls.js.
			expect(build.some((p) => p.includes('/chunks/media-'))).toBe(true);
			expect(w.requests.filter((r) => r.url.includes('/chunks/media-'))).toEqual([]);
			// Nor what only capture, reels and stories use: their pages, chunks and style sheets.
			const later = build.filter((p) => /\/([^/]*\.)?later\./.test(p));
			expect(later.some((p) => p.includes('/nodes/'))).toBe(true);
			expect(later.some((p) => p.endsWith('.css'))).toBe(true);
			expect(w.requests.filter((r) => /\/([^/]*\.)?later\./.test(r.url))).toEqual([]);
		});
	});
}
