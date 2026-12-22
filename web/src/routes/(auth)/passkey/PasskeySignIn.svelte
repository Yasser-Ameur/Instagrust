<script lang="ts">
	import '#lib/auth/forms.css';
	import { onDestroy, tick } from 'svelte';
	import { resolve } from '$app/paths';
	import type { Me } from '#lib/api/types.ts';
	import { armUnlock, retryWait } from '#lib/auth/errors.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import SignedIn from '#lib/auth/SignedIn.svelte';
	import type { SignupResult } from '#lib/auth/signup.ts';
	import { passkeySignIn } from './ceremonies.ts';
	import { completePending } from './pending.ts';
	import { UNSUPPORTED_SIGN_IN, signInMessage } from './messages.ts';
	import { passkeySupported } from './webauthn.ts';

	// Sign in with a passkey. The ceremony starts only on a press: a prompt opened as the page
	// loads would spend the address's sign in budget and surprise the user.
	let {
		supported = passkeySupported(),
		onsignedin = () => {}
	}: {
		supported?: boolean;
		// `kit`: a sign up from this browser for this account, completed by this sign in.
		onsignedin?: (me: Me, kit: SignupResult | null) => void;
	} = $props();

	let failure = $state('');
	let busy = $state(false);
	let locked = $state(false);
	let cancelUnlock = () => {};
	onDestroy(() => cancelUnlock());

	async function start(): Promise<void> {
		if (busy || locked) return;
		failure = '';
		busy = true;
		try {
			const me = await passkeySignIn();
			onsignedin(me, await completePending(me));
		} catch (e) {
			failure = signInMessage(e);
			const wait = retryWait(e);
			if (wait) {
				locked = true;
				cancelUnlock = armUnlock(wait.ms, () => {
					locked = false;
					failure = '';
				});
			}
			await tick();
			document.getElementById('passkey-alert')?.focus();
		} finally {
			busy = false;
		}
	}
</script>

<section class="auth" aria-labelledby="passkey-title">
	<h1 id="passkey-title">Sign in with a passkey</h1>

	{#if me.value}
		<SignedIn username={me.value.user.username} />
	{:else if !supported}
		<p class="auth-lead">{UNSUPPORTED_SIGN_IN}</p>
		<p class="auth-alt"><a href={resolve('/(auth)/login')}>Sign in with your password</a></p>
	{:else}
		<p class="auth-lead">
			Your device or password manager shows the passkeys it keeps for this site. Choose yours.
		</p>
		<div id="passkey-alert" role="alert" tabindex="-1">
			{#if failure}<p class="auth-alert">{failure}</p>{/if}
		</div>
		<button class="auth-button" type="button" disabled={busy || locked} onclick={start}>
			{busy ? 'Waiting for your passkey…' : 'Sign in with a passkey'}
		</button>
		<p class="auth-alt"><a href={resolve('/(auth)/login')}>Sign in with your password</a></p>
		<p class="auth-alt">
			New here? <a href={resolve('/(auth)/passkey/signup')}>Sign up with a passkey</a>
		</p>
	{/if}
</section>
