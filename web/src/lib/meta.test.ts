import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

// Each test starts with no answer kept: the module is loaded anew.
let loadMeta: typeof import('./meta.ts').loadMeta;
let shellMeta: typeof import('./meta.ts').shellMeta;
let refreshMeta: typeof import('./meta.ts').refreshMeta;
let keptMeta: typeof import('./meta.ts').keptMeta;
let refreshMetaWhenVisible: typeof import('./meta.ts').refreshMetaWhenVisible;
beforeEach(async () => {
	vi.resetModules();
	({ loadMeta, shellMeta, refreshMeta, keptMeta, refreshMetaWhenVisible } =
		await import('./meta.ts'));
});
afterEach(() => vi.unstubAllGlobals());

// GET /meta is read by the shell and by the sign up page; one request serves both.
describe('GET /meta', () => {
	it('is sent once for callers that ask while it runs, and again after it failed', async () => {
		const waiting: ((r: Response) => void)[] = [];
		const calls: string[] = [];
		const release = (r: Response) => {
			for (const answer of waiting.splice(0)) answer(r.clone());
		};
		vi.stubGlobal('fetch', (url: string) => {
			calls.push(url);
			return new Promise<Response>((r) => waiting.push(r));
		});
		const a = loadMeta();
		const b = loadMeta();
		release(new Response('{}', { status: 500 }));
		await expect(a).resolves.toBeNull();
		await expect(b).resolves.toBeNull();
		expect(calls).toHaveLength(1);
		const c = loadMeta();
		release(new Response(JSON.stringify({ name: 'x' }), { status: 200 }));
		await expect(c).resolves.toEqual({ name: 'x' });
		expect(calls).toHaveLength(2);
	});

	it('keeps a successful answer for the life of the app, so a later caller sends nothing', async () => {
		const calls: string[] = [];
		vi.stubGlobal('fetch', async (url: string) => {
			calls.push(url);
			return new Response('{"name":"x"}');
		});
		expect(await loadMeta()).toEqual({ name: 'x' });
		// The sign up page opened after the shell's answer came.
		expect(await loadMeta()).toEqual({ name: 'x' });
		expect(await shellMeta(async () => {})).toEqual({ name: 'x' });
		expect(calls).toHaveLength(1);
	});
});

// A page that states what the server does reads GET /meta again when it is shown, so a model that
// aged out while the tab stayed open is not described as in use. Offline it keeps the copy it has.
describe('reading GET /meta again', () => {
	it('sends a request although an answer is kept, and keeps the new answer', async () => {
		const answers = [{ rank_stage2: true }, { rank_stage2: false }];
		const calls: string[] = [];
		vi.stubGlobal('fetch', async (url: string) => {
			calls.push(url);
			return new Response(JSON.stringify(answers.shift()));
		});
		expect(await loadMeta()).toEqual({ rank_stage2: true });
		expect(await refreshMeta()).toEqual({ rank_stage2: false });
		expect(keptMeta()).toEqual({ rank_stage2: false });
		expect(await loadMeta()).toEqual({ rank_stage2: false });
		expect(calls).toHaveLength(2);
	});

	it('falls back to the kept answer when the server does not answer, and to nothing without one', async () => {
		vi.stubGlobal('fetch', async () => new Response('{}', { status: 503 }));
		expect(await refreshMeta()).toBeNull();
		vi.stubGlobal('fetch', async () => new Response('{"name":"x"}'));
		await loadMeta();
		vi.stubGlobal('fetch', () => Promise.reject(new TypeError('offline')));
		expect(await refreshMeta()).toEqual({ name: 'x' });
		expect(keptMeta()).toEqual({ name: 'x' });
	});

	it('shares one request between callers that ask while it runs', async () => {
		const calls: string[] = [];
		vi.stubGlobal('fetch', async (url: string) => {
			calls.push(url);
			return new Response('{"name":"x"}');
		});
		await Promise.all([refreshMeta(), refreshMeta()]);
		expect(calls).toHaveLength(1);
	});
});

describe('the shell footer', () => {
	it('asks GET /meta once more after a short wait when the first answer failed', async () => {
		const answers = [new Response('{}', { status: 503 }), new Response('{"name":"x"}')];
		const calls: string[] = [];
		vi.stubGlobal('fetch', async (url: string) => {
			calls.push(url);
			return answers.shift()!;
		});
		const waits: number[] = [];
		const meta = await shellMeta(async (ms) => void waits.push(ms));
		expect(meta).toMatchObject({ name: 'x' });
		expect(calls).toHaveLength(2);
		expect(waits).toEqual([3_000]);
	});

	it('asks once more only, and not at all after an answer', async () => {
		const calls: string[] = [];
		vi.stubGlobal('fetch', async (url: string) => {
			calls.push(url);
			return new Response('{}', { status: 503 });
		});
		await expect(shellMeta(async () => {})).resolves.toBeNull();
		expect(calls).toHaveLength(2);
		vi.stubGlobal('fetch', async (url: string) => {
			calls.push(url);
			return new Response('{"name":"x"}');
		});
		await shellMeta(async () => {});
		expect(calls).toHaveLength(3);
	});
});

// A page that states what the server does reads it again when its tab is shown again.
describe('refreshMetaWhenVisible', () => {
	function tab(state: 'visible' | 'hidden') {
		const target = new EventTarget();
		const doc = Object.assign(target, { visibilityState: state });
		vi.stubGlobal('document', doc);
		return {
			doc,
			flip: (to: 'visible' | 'hidden') => {
				doc.visibilityState = to;
				target.dispatchEvent(new Event('visibilitychange'));
			}
		};
	}

	it('asks again and hands over the answer only when the tab becomes visible, until stopped', async () => {
		const { flip } = tab('hidden');
		let served = 0;
		vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ name: `n${++served}` })));
		const seen: unknown[] = [];
		const stop = refreshMetaWhenVisible((m) => seen.push(m));
		flip('hidden');
		await Promise.resolve();
		expect(served).toBe(0);
		flip('visible');
		await vi.waitFor(() => expect(seen).toEqual([{ name: 'n1' }]));
		flip('visible');
		await vi.waitFor(() => expect(seen).toEqual([{ name: 'n1' }, { name: 'n2' }]));
		stop();
		flip('visible');
		await new Promise((r) => setTimeout(r, 10));
		expect(served).toBe(2);
	});
});
