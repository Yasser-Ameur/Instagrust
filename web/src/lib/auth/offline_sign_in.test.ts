import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import { OFFLINE_SIGN_IN, network, watchOnline } from '#lib/online.svelte.ts';
import LoginForm from './LoginForm.svelte';

const source = readFileSync(new URL('./LoginForm.svelte', import.meta.url), 'utf8');

// Signing in needs the server. A device without a connection learns it on arrival, from a
// sentence under the heading, instead of after a sign in that cannot answer; a sign in asked for
// offline says the same in the alert above the form and sends nothing.

type Listener = () => void;

function fakeWindow(onLine: boolean) {
	const listeners = new Map<string, Set<Listener>>();
	return {
		navigator: { onLine },
		addEventListener(type: 'online' | 'offline', fn: Listener) {
			if (!listeners.has(type)) listeners.set(type, new Set());
			listeners.get(type)!.add(fn);
		},
		removeEventListener(type: 'online' | 'offline', fn: Listener) {
			listeners.get(type)?.delete(fn);
		},
		fire(type: 'online' | 'offline') {
			this.navigator.onLine = type === 'online';
			for (const fn of listeners.get(type) ?? []) fn();
		},
		count: () => [...listeners.values()].reduce((n, set) => n + set.size, 0)
	};
}

afterEach(() => {
	network.online = true;
});

describe('whether the device is online', () => {
	it('starts from the browser and follows its online and offline events', () => {
		const win = fakeWindow(false);
		const stop = watchOnline(win);
		expect(network.online).toBe(false);
		win.fire('online');
		expect(network.online).toBe(true);
		win.fire('offline');
		expect(network.online).toBe(false);
		stop();
		expect(win.count()).toBe(0);
	});
});

describe('sign in without a connection', () => {
	it('says the device is offline', () => {
		network.online = false;
		const html = render(LoginForm, { props: {} }).body;
		expect(html).toContain(OFFLINE_SIGN_IN);
		expect(html).toMatch(/role="status"/);
	});

	it('says it under the heading to a device that arrives offline, on screen at every size', () => {
		network.online = false;
		const html = render(LoginForm, { props: {} }).body;
		const at = html.indexOf(OFFLINE_SIGN_IN);
		expect(at).toBeGreaterThan(html.indexOf('</h1>'));
		expect(at).toBeLessThan(html.indexOf('id="login-username"'));
	});

	it('keeps a slot after the form for a connection lost later, so its arrival moves nothing', () => {
		network.online = true;
		const html = render(LoginForm, { props: {} }).body;
		const slot = html.lastIndexOf('role="status"');
		expect(slot).toBeGreaterThan(html.indexOf('New here?'));
		expect(html).not.toContain(OFFLINE_SIGN_IN);
	});

	it('puts the sentence in the alert above the form when sign in is asked for offline', () => {
		expect(source).toMatch(
			/if \(!network\.online\) \{\s*formError = OFFLINE_SIGN_IN;[\s\S]*?return;\s*\}[\s\S]*?logIn\(/
		);
	});
});
