// A browser without WebAuthn never starts a passkey ceremony: the passkey pages say so and point
// to the password way, and no request reaches the server. No real authenticator is used in these
// tests: navigator.credentials is a stub.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';

vi.mock('$app/paths', () => ({
	resolve: (p: string) => p.replace(/\/\([a-z]+\)/g, '') || '/'
}));
vi.mock('$app/navigation', () => ({ goto: async () => {}, beforeNavigate: () => {} }));
vi.mock('$app/state', () => ({ page: { url: new URL('http://127.0.0.1/passkey'), status: 200 } }));

const { passkeySupported, PasskeyUnsupported, PasskeyCancelled, getAssertion, createCredential } =
	await import('./webauthn.ts');
const { passkeySignIn } = await import('./ceremonies.ts');
const { UNSUPPORTED_SIGN_IN, UNSUPPORTED_SIGN_UP } = await import('./messages.ts');
const { default: PasskeySignIn } = await import('./PasskeySignIn.svelte');
const { default: PasskeySignup } = await import('./signup/PasskeySignup.svelte');

const meta = {
	product_name: 'x',
	source_url: 'https://example.org',
	licence: 'AGPL-3.0' as const,
	terms_version: 1,
	min_age: 16,
	signup_mode: 'open' as const,
	chat_enabled: true,
	video_enabled: true,
	ranked_enabled: true,
	instants_archive_days: 365,
	public_media_prefix: '/m/'
};

afterEach(() => vi.unstubAllGlobals());

const credentials = (over: Partial<CredentialsContainer> = {}) =>
	({
		create: async () => null,
		get: async () => null,
		...over
	}) as unknown as CredentialsContainer;

describe('passkey support', () => {
	it('needs PublicKeyCredential and navigator.credentials with create and get', () => {
		expect(passkeySupported({})).toBe(false);
		expect(passkeySupported({ navigator: { credentials: credentials() } })).toBe(false);
		expect(passkeySupported({ PublicKeyCredential: function () {}, navigator: {} })).toBe(false);
		expect(
			passkeySupported({
				PublicKeyCredential: function () {},
				navigator: { credentials: credentials() }
			})
		).toBe(true);
	});

	it('refuses a sign in before any request when the browser has no WebAuthn', async () => {
		const fetch = vi.fn();
		vi.stubGlobal('fetch', fetch);
		await expect(passkeySignIn({})).rejects.toBeInstanceOf(PasskeyUnsupported);
		expect(fetch).not.toHaveBeenCalled();
	});

	it('reads a cancelled prompt as cancelled, for a sign in and for a new passkey', async () => {
		const refuse = async () => {
			throw new DOMException(
				'The operation either timed out or was not allowed.',
				'NotAllowedError'
			);
		};
		const host = {
			PublicKeyCredential: function () {},
			navigator: { credentials: credentials({ get: refuse, create: refuse }) }
		};
		const request = { challenge: 'AAAA', rpId: 'localhost' };
		await expect(getAssertion(request, host)).rejects.toBeInstanceOf(PasskeyCancelled);
		const creation = {
			challenge: 'AAAA',
			rp: { id: 'localhost', name: 'localhost' },
			user: { id: 'AAAAAAAAAAAAAAAAAAAAAQ', name: 'ada', displayName: 'ada' },
			pubKeyCredParams: [{ type: 'public-key', alg: -7 }]
		};
		await expect(createCredential(creation, host)).rejects.toBeInstanceOf(PasskeyCancelled);
	});

	it('sends no finish when the user cancels the sign in prompt', async () => {
		const sent: string[] = [];
		vi.stubGlobal('fetch', async (url: string) => {
			sent.push(url);
			return new Response(
				JSON.stringify({
					challenge_id: 'token',
					options: { challenge: 'AAAA', rpId: 'localhost' }
				}),
				{ status: 200, headers: { 'Content-Type': 'application/json' } }
			);
		});
		const host = {
			PublicKeyCredential: function () {},
			navigator: {
				credentials: credentials({
					get: async () => {
						throw new DOMException('cancelled', 'NotAllowedError');
					}
				})
			}
		};
		await expect(passkeySignIn(host)).rejects.toBeInstanceOf(PasskeyCancelled);
		expect(sent).toEqual(['/api/v1/auth/login/passkey/start']);
	});
});

describe('the passkey pages without WebAuthn', () => {
	it('sign in says so and links the password sign in, with no passkey button', () => {
		const html = render(PasskeySignIn, { props: { supported: false } }).body;
		expect(html).toContain(UNSUPPORTED_SIGN_IN);
		expect(html).toMatch(/href="\/login"/);
		expect(html).not.toContain('Sign in with a passkey</button>');
	});

	it('sign in offers the passkey button when the browser has WebAuthn', () => {
		const html = render(PasskeySignIn, { props: { supported: true } }).body;
		expect(html).not.toContain(UNSUPPORTED_SIGN_IN);
		expect(html).toMatch(/<button[^>]*>\s*Sign in with a passkey\s*<\/button>/);
	});

	it('sign up says so and links the password sign up, with no form', () => {
		const html = render(PasskeySignup, { props: { supported: false, meta, wasm: true } }).body;
		expect(html).toContain(UNSUPPORTED_SIGN_UP);
		expect(html).toMatch(/href="\/signup"/);
		expect(html).not.toContain('<form');
	});
});

describe('the privacy notice at passkey sign up', () => {
	it('is linked beside the terms', () => {
		const html = render(PasskeySignup, { props: { supported: true, meta, wasm: true } }).body;
		expect(html).toMatch(/<a[^>]*href="\/legal\/privacy"[^>]*>[\s\S]*?privacy notice/i);
	});
});
