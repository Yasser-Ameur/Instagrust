<script lang="ts">
	import '#lib/auth/forms.css';
	import { onDestroy, tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { PASSWORD_HINT } from '#lib/auth/password.ts';
	import { resolve } from '$app/paths';
	import { armUnlock, retryWait } from '#lib/auth/errors.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import SignedIn from '#lib/auth/SignedIn.svelte';
	import { recoverMessage } from '../passkey/messages.ts';
	import { recover, validateRecover, type RecoverFields } from './recover.ts';

	// Recovery with a code from the recovery kit: the code and the username set a new password,
	// and the user is signed in. The fields keep nothing after the answer.
	let username = $state('');
	let code = $state('');
	let password = $state('');
	let show = $state(false);
	let errors: Partial<Record<keyof RecoverFields, string>> = $state({});
	let formError = $state('');
	let busy = $state(false);
	let locked = $state(false);
	let done = $state(false);
	let cancelUnlock = () => {};
	onDestroy(() => cancelUnlock());

	const IDS: [keyof RecoverFields, string][] = [
		['username', 'recover-username'],
		['code', 'recover-code'],
		['password', 'recover-password']
	];

	function describedBy(field: keyof RecoverFields, id: string): string {
		return errors[field] ? `${id}-hint ${id}-error` : `${id}-hint`;
	}

	async function focusFirst(): Promise<void> {
		await tick();
		const first = IDS.find(([field]) => errors[field]);
		document.getElementById(first ? first[1] : 'recover-alert')?.focus();
	}

	async function submit(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (busy || locked) return;
		const fields = { username, code, password };
		errors = validateRecover(fields);
		formError = '';
		if (Object.keys(errors).length > 0) return focusFirst();
		busy = true;
		try {
			await recover(fields);
			code = '';
			password = '';
			done = true;
		} catch (e) {
			formError = recoverMessage(e);
			const wait = retryWait(e);
			if (wait) {
				locked = true;
				cancelUnlock = armUnlock(wait.ms, () => {
					locked = false;
					formError = '';
				});
			}
			await focusFirst();
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head>
	<title>Use a recovery code · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="auth" aria-labelledby="recover-title">
	<h1 id="recover-title">Use a recovery code</h1>

	{#if done}
		<p class="auth-lead" role="status">
			Your new password is set and you are signed in. Your other sessions were signed out, and the
			code you used no longer works.
		</p>
		<p class="auth-hint">Get new recovery codes in your security settings if you have few left.</p>
		<p class="auth-hint">
			If you also lost every device and your recovery key, reset your chat identity next.
		</p>
		<div class="actions">
			<button
				class="auth-button"
				type="button"
				onclick={() => goto(resolve('/(app)'), { replaceState: true })}
			>
				Continue
			</button>
			<a class="auth-link" href={resolve('/(app)/settings/security')}>Security settings</a>
			<a class="auth-link" href={resolve('/(app)/settings/identity')}>Reset your chat identity</a>
		</div>
	{:else if me.value}
		<SignedIn username={me.value.user.username} />
	{:else}
		<p class="auth-lead">
			A code from your recovery kit sets a new password. Each code works once.
		</p>
		<div id="recover-alert" role="alert" tabindex="-1">
			{#if formError}<p class="auth-alert">{formError}</p>{/if}
		</div>
		<form novalidate onsubmit={submit}>
			<div class="auth-field">
				<label for="recover-username">Username</label>
				<input
					id="recover-username"
					type="text"
					inputmode="text"
					autocomplete="username"
					autocapitalize="none"
					autocorrect="off"
					spellcheck="false"
					enterkeyhint="next"
					dir="auto"
					aria-invalid={errors.username ? 'true' : undefined}
					aria-describedby={errors.username ? 'recover-username-error' : undefined}
					bind:value={username}
				/>
				{#if errors.username}
					<p class="auth-error" id="recover-username-error">{errors.username}</p>
				{/if}
			</div>
			<div class="auth-field">
				<label for="recover-code">Recovery code</label>
				<input
					id="recover-code"
					type="text"
					inputmode="text"
					autocomplete="one-time-code"
					autocapitalize="characters"
					autocorrect="off"
					spellcheck="false"
					enterkeyhint="next"
					dir="ltr"
					aria-invalid={errors.code ? 'true' : undefined}
					aria-describedby={describedBy('code', 'recover-code')}
					bind:value={code}
				/>
				<p class="auth-hint" id="recover-code-hint">12 characters, with or without hyphens.</p>
				{#if errors.code}<p class="auth-error" id="recover-code-error">{errors.code}</p>{/if}
			</div>
			<div class="auth-field">
				<label for="recover-password">New password</label>
				<div class="auth-password">
					<input
						id="recover-password"
						type={show ? 'text' : 'password'}
						autocomplete="new-password"
						autocapitalize="none"
						autocorrect="off"
						spellcheck="false"
						enterkeyhint="go"
						aria-invalid={errors.password ? 'true' : undefined}
						aria-describedby={describedBy('password', 'recover-password')}
						bind:value={password}
					/>
					<button
						class="auth-secondary"
						type="button"
						aria-label="Show password"
						aria-controls="recover-password"
						aria-pressed={show ? 'true' : 'false'}
						onclick={() => (show = !show)}
					>
						Show
					</button>
				</div>
				<p class="auth-hint" id="recover-password-hint">{PASSWORD_HINT}</p>
				{#if errors.password}
					<p class="auth-error" id="recover-password-error">{errors.password}</p>
				{/if}
			</div>
			<button class="auth-button" type="submit" disabled={busy || locked}>
				{busy ? 'Setting your password…' : 'Set password and sign in'}
			</button>
		</form>
		<p class="auth-alt"><a href={resolve('/(auth)/login')}>Back to sign in</a></p>
	{/if}
</section>

<style>
	.actions {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin-block-start: var(--space-4);
	}
</style>
