<script lang="ts">
	import '#lib/auth/forms.css';
	import { onDestroy, onMount, tick } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { ApiFailure } from '#lib/api/client.ts';
	import type { Meta } from '#lib/api/types.ts';
	import { armUnlock, retryWait } from '#lib/auth/errors.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import SignedIn from '#lib/auth/SignedIn.svelte';
	import {
		LEAVE_PENDING,
		NO_WASM_REASON,
		validateSignup,
		type FieldErrors,
		type SignupResult
	} from '#lib/auth/signup.ts';
	import { loadIdentityModule, type IdentityModule } from '#lib/identity/wasm.ts';
	import {
		PENDING_NOTICE,
		SETTLE_OTHER_ACCOUNT,
		SETTLE_REFUSED,
		SIGNUP_EXPIRED,
		SIGNUP_UNCONFIRMED,
		UNSUPPORTED_SIGN_UP,
		signInMessage,
		signupMessage
	} from '../messages.ts';
	import { pendingSignups } from '../pending.ts';
	import { passkeySupported } from '../webauthn.ts';
	import {
		OtherAccount,
		RefusedAfterPasskey,
		SettleRefused,
		SignupExpired,
		SignupUnconfirmed,
		passkeySignupFlow
	} from './flow.ts';

	let {
		meta,
		wasm,
		supported = passkeySupported(),
		onsignedup = () => {},
		load = loadIdentityModule
	}: {
		// undefined while GET /meta is in flight, null when it did not answer
		meta: Meta | null | undefined;
		wasm: boolean;
		supported?: boolean;
		onsignedup?: (result: SignupResult, username: string) => void;
		load?: () => Promise<IdentityModule>;
	} = $props();

	const MONTHS = [
		'January',
		'February',
		'March',
		'April',
		'May',
		'June',
		'July',
		'August',
		'September',
		'October',
		'November',
		'December'
	];

	// svelte-ignore state_referenced_locally
	const flow = passkeySignupFlow(load);

	let username = $state('');
	let birthMonth = $state('');
	let birthYear = $state('');
	let terms = $state(false);
	let inviteCode = $state('');
	let errors: FieldErrors = $state({});
	let formError = $state('');
	let busy = $state(false);
	let locked = $state(false);
	let cancelUnlock = () => {};
	// 'form', then after a finish of unknown outcome 'unconfirmed' (sign in with the new passkey).
	let step: 'form' | 'unconfirmed' = $state('form');
	// Sign ups from this browser that may have made an account, dropped after 30 days.
	let pendingCount = $state(0);
	onMount(() => {
		pendingSignups().then((n) => (pendingCount = n));
	});

	const FIELD_IDS: [keyof FieldErrors, string][] = [
		['username', 'psu-username'],
		['birth', 'psu-month'],
		['invite', 'psu-invite'],
		['terms', 'psu-terms']
	];

	function describedBy(field: keyof FieldErrors, id: string): string {
		return errors[field] ? `${id}-hint ${id}-error` : `${id}-hint`;
	}

	async function focusFirstError(): Promise<void> {
		await tick();
		const first = FIELD_IDS.find(([field]) => errors[field]);
		document.getElementById(first ? first[1] : 'psu-alert')?.focus();
	}

	$effect(() => {
		if (wasm && supported && meta && meta.signup_mode !== 'closed' && !me.value)
			load().catch(() => {});
	});

	onDestroy(() => {
		cancelUnlock();
		flow.restart();
	});

	// While the account may exist unconfirmed, leaving loses the identity its seed needs.
	beforeNavigate((navigation) => {
		if (step === 'form') return;
		if (navigation.type === 'leave') navigation.cancel();
		else if (!confirm(LEAVE_PENDING)) navigation.cancel();
	});

	function lockFor(e: unknown): void {
		const wait = retryWait(e);
		if (!wait) return;
		locked = true;
		cancelUnlock = armUnlock(wait.ms, () => {
			locked = false;
			formError = '';
		});
	}

	async function submit(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!meta || busy || locked) return;
		const fields = { username, birthYear, birthMonth, terms, inviteCode };
		// The password rules do not apply: there is no password. A filler that passes them keeps
		// the other checks exactly those of password sign up.
		errors = validateSignup({ ...fields, password: 'x'.repeat(12) }, meta.signup_mode);
		formError = '';
		if (Object.keys(errors).length > 0) {
			formError = 'Some fields need a change. Each one says what to fix.';
			await focusFirstError();
			return;
		}
		busy = true;
		try {
			const result = await flow.submit(fields, meta);
			onsignedup(result, username);
		} catch (e) {
			if (e instanceof SignupUnconfirmed) {
				step = 'unconfirmed';
				formError = SIGNUP_UNCONFIRMED;
			} else if (e instanceof SignupExpired) {
				formError = SIGNUP_EXPIRED;
			} else {
				const failure = e instanceof RefusedAfterPasskey ? e.failure : e;
				const text = signupMessage(failure, meta, e instanceof RefusedAfterPasskey);
				const code = failure instanceof ApiFailure ? failure.code : '';
				if (code === 'username_taken') errors = { username: text };
				else if (code === 'under_minimum_age') errors = { birth: text };
				else if (code === 'forbidden' && meta.signup_mode === 'invite') errors = { invite: text };
				formError = text;
				lockFor(failure);
			}
			await focusFirstError();
		} finally {
			busy = false;
		}
	}

	async function signIn(): Promise<void> {
		if (busy) return;
		busy = true;
		try {
			const result = await flow.signIn();
			step = 'form';
			onsignedup(result, result.me.user.username);
		} catch (e) {
			if (e instanceof SettleRefused) formError = SETTLE_REFUSED;
			else if (e instanceof OtherAccount) formError = SETTLE_OTHER_ACCOUNT;
			else {
				formError = signInMessage(e);
				lockFor(e);
			}
			await tick();
			document.getElementById('psu-alert')?.focus();
		} finally {
			busy = false;
		}
	}
</script>

<section class="auth" aria-labelledby="psu-title">
	<h1 id="psu-title">Sign up with a passkey</h1>

	{#if step !== 'form'}
		<div id="psu-alert" role="alert" tabindex="-1">
			<p class="auth-alert">{formError}</p>
		</div>
		<button class="auth-button" type="button" disabled={busy || locked} onclick={signIn}>
			{busy ? 'Waiting for your passkey…' : 'Sign in with your new passkey'}
		</button>
	{:else if me.value}
		<SignedIn username={me.value.user.username} />
	{:else if !supported}
		<p class="auth-lead">{UNSUPPORTED_SIGN_UP}</p>
		<p class="auth-alt"><a href={resolve('/(auth)/signup')}>Sign up with a password</a></p>
	{:else if meta === undefined}
		<p class="auth-lead" aria-busy="true">Loading…</p>
	{:else if meta === null}
		<p class="auth-lead">
			The server could not be reached, so sign up cannot start. Check your connection and reload the
			page.
		</p>
	{:else if meta.signup_mode === 'closed'}
		<p class="auth-lead">Sign up is closed right now.</p>
		<p class="auth-alt">Already signed up? <a href={resolve('/(auth)/passkey')}>Sign in</a></p>
	{:else if !wasm}
		<p class="auth-lead">{NO_WASM_REASON}</p>
		<p class="auth-alt"><a href={resolve('/(auth)/passkey')}>Sign in</a></p>
	{:else}
		<p class="auth-lead">
			You sign in with a passkey that your device or password manager keeps, with no password. After
			sign up you get a recovery kit to keep somewhere safe.
		</p>

		{#if pendingCount > 0}
			<p class="auth-hint">{PENDING_NOTICE}</p>
			<p class="auth-alt"><a href={resolve('/(auth)/passkey')}>Sign in with a passkey</a></p>
		{/if}

		<div id="psu-alert" role="alert" tabindex="-1">
			{#if formError}<p class="auth-alert">{formError}</p>{/if}
		</div>

		<form
			class="auth-signup"
			class:invite={meta.signup_mode === 'invite'}
			novalidate
			onsubmit={submit}
		>
			<div class="auth-field su-user">
				<label for="psu-username">Username</label>
				<input
					id="psu-username"
					type="text"
					inputmode="text"
					autocomplete="username"
					autocapitalize="none"
					autocorrect="off"
					spellcheck="false"
					enterkeyhint="next"
					dir="auto"
					required
					aria-invalid={errors.username ? 'true' : undefined}
					aria-describedby={describedBy('username', 'psu-username')}
					bind:value={username}
				/>
				<p class="auth-hint" id="psu-username-hint">
					3 to 30 letters, digits, underscores or dots.
				</p>
				{#if errors.username}
					<p class="auth-error" id="psu-username-error">{errors.username}</p>
				{/if}
			</div>

			<fieldset class="auth-field su-birth">
				<legend>Birth month</legend>
				<div class="auth-row">
					<div class="auth-field">
						<label for="psu-month">Month</label>
						<select
							id="psu-month"
							autocomplete="bday-month"
							aria-invalid={errors.birth ? 'true' : undefined}
							aria-describedby={describedBy('birth', 'psu-birth')}
							bind:value={birthMonth}
						>
							<option value="">Choose</option>
							{#each MONTHS as name, i (name)}
								<option value={String(i + 1).padStart(2, '0')}>{name}</option>
							{/each}
						</select>
					</div>
					<div class="auth-field">
						<label for="psu-year">Year</label>
						<input
							id="psu-year"
							type="text"
							inputmode="numeric"
							autocomplete="bday-year"
							maxlength="4"
							enterkeyhint="next"
							aria-invalid={errors.birth ? 'true' : undefined}
							bind:value={birthYear}
						/>
					</div>
				</div>
				<p class="auth-hint" id="psu-birth-hint">
					Month and year only. You need to be at least {meta.min_age} to sign up.
				</p>
				{#if errors.birth}
					<p class="auth-error" id="psu-birth-error">{errors.birth}</p>
				{/if}
			</fieldset>

			{#if meta.signup_mode === 'invite'}
				<div class="auth-field su-invite">
					<label for="psu-invite">Invite code</label>
					<input
						id="psu-invite"
						type="text"
						inputmode="text"
						autocomplete="off"
						autocapitalize="characters"
						autocorrect="off"
						spellcheck="false"
						enterkeyhint="next"
						dir="auto"
						required
						aria-invalid={errors.invite ? 'true' : undefined}
						aria-describedby={describedBy('invite', 'psu-invite')}
						bind:value={inviteCode}
					/>
					<p class="auth-hint" id="psu-invite-hint">
						The code you were given, with or without hyphens.
					</p>
					{#if errors.invite}
						<p class="auth-error" id="psu-invite-error">{errors.invite}</p>
					{/if}
				</div>
			{/if}

			<div class="auth-field su-terms">
				<label class="auth-check" for="psu-terms">
					<input
						id="psu-terms"
						type="checkbox"
						required
						aria-invalid={errors.terms ? 'true' : undefined}
						aria-describedby={describedBy('terms', 'psu-terms')}
						bind:checked={terms}
					/>
					I accept the terms
				</label>
				<p class="auth-hint" id="psu-terms-hint">
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the legal pages are plain paths and the app has no base path -->
					<a class="auth-link" href="/legal/terms" target="_blank" rel="noopener">
						Read the terms (opens in a new tab)
					</a>
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the legal pages are plain paths and the app has no base path -->
					<a class="auth-link" href="/legal/privacy" target="_blank" rel="noopener">
						Read the privacy notice (opens in a new tab)
					</a>
				</p>
				{#if errors.terms}
					<p class="auth-error" id="psu-terms-error">{errors.terms}</p>
				{/if}
			</div>

			<button class="auth-button su-submit" type="submit" disabled={busy || locked}>
				{busy ? 'Creating your account…' : 'Create account with a passkey'}
			</button>
		</form>

		<p class="auth-alt"><a href={resolve('/(auth)/signup')}>Sign up with a password instead</a></p>
		<p class="auth-alt">Already signed up? <a href={resolve('/(auth)/passkey')}>Sign in</a></p>
	{/if}
</section>
