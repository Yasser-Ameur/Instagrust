import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Meta } from '#lib/api/types.ts';
import { wasmSupported } from '#lib/identity/wasm.ts';
import SignupForm from './SignupForm.svelte';
import { IdentityFailure, NO_WASM_REASON, signupFlow } from './signup.ts';

const meta: Meta = {
	product_name: 'Example',
	source_url: 'https://code.example.org/snd',
	licence: 'AGPL-3.0',
	terms_version: 1,
	min_age: 16,
	signup_mode: 'open',
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 365,
	public_media_prefix: '/m/'
};

const fields = {
	username: 'ada',
	password: 'correct horse battery',
	birthYear: '1990',
	birthMonth: '04',
	terms: true,
	inviteCode: ''
};

afterEach(() => {
	vi.unstubAllGlobals();
});

describe('a browser without WebAssembly', () => {
	it('is detected', () => {
		expect(wasmSupported()).toBe(true);
		vi.stubGlobal('WebAssembly', undefined);
		expect(wasmSupported()).toBe(false);
	});

	it('sees the one line reason instead of the form', () => {
		const html = render(SignupForm, { props: { meta, wasm: false } }).body;
		expect(html).not.toContain('<form');
		expect(html).toContain(NO_WASM_REASON);
		expect(NO_WASM_REASON).not.toContain('\n');
		// Signing in still works, so the page points there.
		expect(html).toMatch(/href="\/login"/);
	});

	it('sends no sign up when the module cannot be loaded', async () => {
		const fetch = vi.fn();
		vi.stubGlobal('fetch', fetch);
		const failure = await signupFlow(async () => {
			throw new TypeError('Failed to fetch dynamically imported module: /wasm/sn_mls.js');
		})
			.submit(fields, meta)
			.catch((e: unknown) => e);
		expect(failure).toBeInstanceOf(IdentityFailure);
		expect((failure as Error).message).toMatch(/could not be loaded/);
		expect((failure as Error).message).not.toContain('sn_mls');
		expect(fetch).not.toHaveBeenCalled();
	});

	it('sends no sign up when the module fails while creating the identity', async () => {
		const fetch = vi.fn();
		vi.stubGlobal('fetch', fetch);
		const broken = {
			generate_identity: () => {
				throw new Error('unreachable');
			},
			recovery_key_generate: () => '',
			recovery_key_parse: () => new Uint8Array(32),
			new_identity_escrow: () => '{}'
		};
		const failure = await signupFlow(async () => broken)
			.submit(fields, meta)
			.catch((e: unknown) => e);
		expect(failure).toBeInstanceOf(IdentityFailure);
		expect((failure as Error).message).toMatch(/could not be created/);
		expect(fetch).not.toHaveBeenCalled();
	});
});
