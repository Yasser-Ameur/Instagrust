// The step up prompt offers what the user can confirm with: the password they have, and a passkey
// when they hold one and the browser can use it. No real authenticator is used: navigator.credentials
// is a stub.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';

const { stepUpOffer, steppedUpRecently, markSteppedUp, clearSteppedUp, STEP_UP_WINDOW_MS } =
	await import('./stepup.ts');
const { stepUpWithPasskey } = await import('./stepup.ts');
const { NO_WAY_TO_CONFIRM } = await import('./messages.ts');
const { default: StepUp } = await import('./StepUp.svelte');

afterEach(() => {
	vi.unstubAllGlobals();
	clearSteppedUp();
});

const passkeyButton = /<button[^>]*>\s*Use a passkey\s*<\/button>/;

describe('what the step up offers', () => {
	it('offers the passkey when the user has one and the browser can use it', () => {
		expect(stepUpOffer({ has_password: true }, 1, true)).toEqual({ password: true, passkey: true });
		expect(stepUpOffer({ has_password: false }, 2, true)).toEqual({
			password: false,
			passkey: true
		});
	});

	it('offers no passkey without one, or in a browser without WebAuthn', () => {
		expect(stepUpOffer({ has_password: true }, 0, true)).toEqual({
			password: true,
			passkey: false
		});
		expect(stepUpOffer({ has_password: true }, 3, false)).toEqual({
			password: true,
			passkey: false
		});
	});
});

describe('the step up prompt', () => {
	it('shows the passkey button and the password field when both are offered', () => {
		const html = render(StepUp, {
			props: { offer: { password: true, passkey: true }, onconfirm: async () => {} }
		}).body;
		expect(html).toMatch(passkeyButton);
		expect(html).toMatch(/<input[^>]*autocomplete="current-password"/);
		expect(html).toMatch(/<label[^>]*for="step-up-password"/);
	});

	it('shows the passkey button alone for a user without a password', () => {
		const html = render(StepUp, {
			props: { offer: { password: false, passkey: true }, onconfirm: async () => {} }
		}).body;
		expect(html).toMatch(passkeyButton);
		expect(html).not.toContain('current-password');
	});

	it('shows the password alone without a passkey', () => {
		const html = render(StepUp, {
			props: { offer: { password: true, passkey: false }, onconfirm: async () => {} }
		}).body;
		expect(html).not.toMatch(passkeyButton);
		expect(html).toContain('current-password');
	});

	it('says when nothing can confirm the change', () => {
		const html = render(StepUp, {
			props: { offer: { password: false, passkey: false }, onconfirm: async () => {} }
		}).body;
		expect(html).toContain(NO_WAY_TO_CONFIRM);
		expect(html).not.toMatch(passkeyButton);
	});
});

describe('the passkey step up', () => {
	it('starts, asks the authenticator and finishes on the server, then counts as recent', async () => {
		const sent: { url: string; body: unknown }[] = [];
		vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
			sent.push({ url, body: JSON.parse(String(init.body)) });
			if (url.endsWith('/start'))
				return new Response(
					JSON.stringify({
						challenge_id: '77',
						options: { challenge: 'AQID', allowCredentials: [{ type: 'public-key', id: 'BAUG' }] }
					}),
					{ status: 200, headers: { 'Content-Type': 'application/json' } }
				);
			return new Response(null, { status: 204 });
		});
		let asked: CredentialRequestOptions | undefined;
		const host = {
			PublicKeyCredential: function () {},
			navigator: {
				credentials: {
					create: async () => null,
					get: async (o: CredentialRequestOptions) => {
						asked = o;
						return { toJSON: () => ({ id: 'BAUG', type: 'public-key' }) };
					}
				} as unknown as CredentialsContainer
			}
		};
		expect(steppedUpRecently(0)).toBe(false);
		await stepUpWithPasskey(host, 1000);
		expect([...new Uint8Array(asked!.publicKey!.challenge as ArrayBuffer)]).toEqual([1, 2, 3]);
		expect(sent).toEqual([
			{ url: '/api/v1/me/step-up/passkey/start', body: {} },
			{
				url: '/api/v1/me/step-up/passkey/finish',
				body: { challenge_id: '77', credential: { id: 'BAUG', type: 'public-key' } }
			}
		]);
		expect(steppedUpRecently(1000 + STEP_UP_WINDOW_MS - 1)).toBe(true);
		expect(steppedUpRecently(1000 + STEP_UP_WINDOW_MS)).toBe(false);
	});

	it('is shorter than the server window of 10 minutes', () => {
		expect(STEP_UP_WINDOW_MS).toBeLessThan(10 * 60_000);
		markSteppedUp(0);
		clearSteppedUp();
		expect(steppedUpRecently(1)).toBe(false);
	});
});
