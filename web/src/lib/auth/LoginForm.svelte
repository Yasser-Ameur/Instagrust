<script lang="ts">
	import './forms.css';
	import { onDestroy, tick } from 'svelte';
	import { resolve } from '$app/paths';
	import type { Me } from '#lib/api/types.ts';
	import { armUnlock, errorMessage, retryWait } from './errors.ts';
	import { logIn } from './login.ts';
	import { OFFLINE_SIGN_IN, network } from '#lib/online.svelte.ts';
	import { me } from './session.svelte.ts';
	import SignedIn from './SignedIn.svelte';

	let { onsignedin = () => {} }: { onsignedin?: (me: Me) => void } = $props();

	let username = $state('');
	let password = $state('');
	let showPassword = $state(false);
	let missing: { username?: string; password?: string } = $state({});
	let formError = $state('');
	let busy = $state(false);
	let locked = $state(false);
	let cancelUnlock = () => {};
	// A device that arrives offline hears it under the heading, in the first render, so the
	// sentence moves nothing; its place is kept once the connection comes back. A connection lost
	// later is told in the slot after the form, whose arrival moves nothing either.
	const arrivedOffline = !network.online;

	onDestroy(() => cancelUnlock());

	function describedBy(field: 'username' | 'password', id: string): string | undefined {
		return missing[field] ? `${id}-error` : undefined;
	}

	async function focus(id: string): Promise<void> {
		await tick();
		document.getElementById(id)?.focus();
	}

	async function submit(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (busy || locked) return;
		formError = '';
		missing = {};
		if (username === '') missing.username = 'Enter your username.';
		if (password === '') missing.password = 'Enter your password.';
		if (missing.username || missing.password) {
			await focus(missing.username ? 'login-username' : 'login-password');
			return;
		}
		if (!network.online) {
			formError = OFFLINE_SIGN_IN;
			await focus('login-alert');
			return;
		}
		busy = true;
		try {
			const me = await logIn(username, password);
			password = '';
			onsignedin(me);
		} catch (e) {
			// Context matters only to sign up; sign in has no age or mode.
			formError = errorMessage('login', e, { minAge: 0, mode: 'open' });
			const wait = retryWait(e);
			if (wait) {
				locked = true;
				cancelUnlock = armUnlock(wait.ms, () => {
					locked = false;
					formError = '';
				});
			}
			await focus('login-alert');
		} finally {
			busy = false;
		}
	}
</script>

<section class="auth" aria-labelledby="login-title">
	<h1 id="login-title">Sign in</h1>

	{#if me.value}
		<SignedIn username={me.value.user.username} />
	{:else}
		{#if arrivedOffline}
			<p class="auth-lead" class:back-online={network.online} role="status">{OFFLINE_SIGN_IN}</p>
		{/if}
		<div id="login-alert" role="alert" tabindex="-1">
			{#if formError}<p class="auth-alert">{formError}</p>{/if}
		</div>

		<form class="auth-columns" novalidate onsubmit={submit}>
			<div class="auth-field">
				<label for="login-username">Username</label>
				<input
					id="login-username"
					type="text"
					inputmode="text"
					autocomplete="username"
					autocapitalize="none"
					autocorrect="off"
					spellcheck="false"
					enterkeyhint="next"
					dir="auto"
					required
					aria-invalid={missing.username ? 'true' : undefined}
					aria-describedby={describedBy('username', 'login-username')}
					bind:value={username}
				/>
				{#if missing.username}
					<p class="auth-error" id="login-username-error">{missing.username}</p>
				{/if}
			</div>

			<div class="auth-field">
				<label for="login-password">Password</label>
				<div class="auth-password">
					<input
						id="login-password"
						type={showPassword ? 'text' : 'password'}
						autocomplete="current-password"
						autocapitalize="none"
						autocorrect="off"
						spellcheck="false"
						enterkeyhint="go"
						required
						aria-invalid={missing.password ? 'true' : undefined}
						aria-describedby={describedBy('password', 'login-password')}
						bind:value={password}
					/>
					<button
						class="auth-secondary"
						type="button"
						aria-label="Show password"
						aria-controls="login-password"
						aria-pressed={showPassword ? 'true' : 'false'}
						onclick={() => (showPassword = !showPassword)}
					>
						Show
					</button>
				</div>
				{#if missing.password}
					<p class="auth-error" id="login-password-error">{missing.password}</p>
				{/if}
			</div>

			<button class="auth-button" type="submit" disabled={busy || locked}>
				{busy ? 'Signing in…' : 'Sign in'}
			</button>
		</form>

		<p class="auth-alt">New here? <a href={resolve('/(auth)/signup')}>Sign up</a></p>
		<p class="auth-alt"><a href={resolve('/(auth)/passkey')}>Sign in with a passkey</a></p>
		<p class="auth-alt">
			Forgot your password? <a href={resolve('/(auth)/recover')}>Use a recovery code</a>
		</p>
		{#if !arrivedOffline}
			<!-- Last on the screen, so the sentence arriving or leaving moves nothing above it. -->
			<p class="auth-alt" role="status">{network.online ? '' : OFFLINE_SIGN_IN}</p>
		{/if}
	{/if}
</section>
