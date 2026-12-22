<script lang="ts">
	import './forms.css';
	import { onDestroy, tick } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { PASSWORD_HINT } from './password.ts';
	import { resolve } from '$app/paths';
	import { ApiFailure } from '#lib/api/client.ts';
	import type { Meta } from '#lib/api/types.ts';
	import { loadIdentityModule, type IdentityModule } from '#lib/identity/wasm.ts';
	import { armUnlock, errorMessage, retryWait } from './errors.ts';
	import { me } from './session.svelte.ts';
	import SignedIn from './SignedIn.svelte';
	import {
		LEAVE_PENDING,
		NO_WASM_REASON,
		UnconfirmedSignup,
		signupFlow,
		validateSignup,
		type FieldErrors,
		type SignupResult
	} from './signup.ts';

	let {
		meta,
		wasm,
		onsignedup = () => {},
		load = loadIdentityModule
	}: {
		// undefined while GET /meta is in flight, null when it did not answer
		meta: Meta | null | undefined;
		wasm: boolean;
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

	// One flow per page: it keeps a sent identity whose outcome is unknown, so a retry resends it.
	// svelte-ignore state_referenced_locally
	const flow = signupFlow(load);

	let username = $state('');
	let password = $state('');
	let birthMonth = $state('');
	let birthYear = $state('');
	let terms = $state(false);
	let inviteCode = $state('');
	let showPassword = $state(false);

	let errors: FieldErrors = $state({});
	let formError = $state('');
	let busy = $state(false);
	let locked = $state(false);
	// While true, the fields are read only: the retry must send what was sent.
	let unconfirmed = $state(false);
	let cancelUnlock = () => {};

	// Field ids in the order they appear, for moving focus to the first error.
	const FIELD_IDS: [keyof FieldErrors, string][] = [
		['username', 'signup-username'],
		['password', 'signup-password'],
		['birth', 'signup-month'],
		['invite', 'signup-invite'],
		['terms', 'signup-terms']
	];

	function describedBy(field: keyof FieldErrors, id: string): string {
		return errors[field] ? `${id}-hint ${id}-error` : `${id}-hint`;
	}

	async function focusFirstError(): Promise<void> {
		await tick();
		const first = FIELD_IDS.find(([field]) => errors[field]);
		document.getElementById(first ? first[1] : 'signup-alert')?.focus();
	}

	// Once the form shows, start fetching the module while the user types; the load runs once
	// per page, and a failure here is reported at submit.
	$effect(() => {
		if (wasm && meta && meta.signup_mode !== 'closed' && !me.value) load().catch(() => {});
	});

	onDestroy(() => cancelUnlock());

	// While a sent sign up has an unknown outcome, leaving loses the identity the retry needs.
	// Closing or reloading the tab gets the browser's own prompt; a link in the app gets ours.
	beforeNavigate((navigation) => {
		if (!unconfirmed) return;
		if (navigation.type === 'leave') navigation.cancel();
		else if (!confirm(LEAVE_PENDING)) navigation.cancel();
	});

	async function submit(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!meta || busy || locked) return;
		const fields = { username, password, birthYear, birthMonth, terms, inviteCode };
		errors = flow.pending ? {} : validateSignup(fields, meta.signup_mode);
		formError = '';
		if (Object.keys(errors).length > 0) {
			formError = 'Some fields need a change. Each one says what to fix.';
			await focusFirstError();
			return;
		}
		busy = true;
		try {
			const result = await flow.submit(fields, meta);
			unconfirmed = false;
			password = '';
			onsignedup(result, username);
		} catch (e) {
			unconfirmed = e instanceof UnconfirmedSignup;
			const text = errorMessage('signup', e, { minAge: meta.min_age, mode: meta.signup_mode });
			const code = e instanceof ApiFailure ? e.code : '';
			if (code === 'username_taken') errors = { username: text };
			else if (code === 'under_minimum_age') errors = { birth: text };
			else if (code === 'forbidden' && meta.signup_mode === 'invite') errors = { invite: text };
			formError = text;
			const wait = retryWait(e);
			if (wait) {
				locked = true;
				cancelUnlock = armUnlock(wait.ms, () => {
					locked = false;
					formError = '';
				});
			}
			await focusFirstError();
		} finally {
			busy = false;
		}
	}
</script>

<section class="auth" aria-labelledby="signup-title">
	<h1 id="signup-title">Sign up</h1>

	{#if me.value}
		<SignedIn username={me.value.user.username} />
	{:else if meta === undefined}
		<p class="auth-lead" aria-busy="true">Loading…</p>
	{:else if meta === null}
		<p class="auth-lead">
			The server could not be reached, so sign up cannot start. Check your connection and reload the
			page.
		</p>
	{:else if meta.signup_mode === 'closed'}
		<p class="auth-lead">Sign up is closed right now.</p>
		<p class="auth-alt">Already signed up? <a href={resolve('/(auth)/login')}>Sign in</a></p>
	{:else if !wasm}
		<p class="auth-lead">{NO_WASM_REASON}</p>
		<p class="auth-alt"><a href={resolve('/(auth)/login')}>Sign in</a></p>
	{:else}
		<p class="auth-lead">After sign up you get a recovery kit to keep somewhere safe.</p>

		<div id="signup-alert" role="alert" tabindex="-1">
			{#if formError}<p class="auth-alert">{formError}</p>{/if}
		</div>

		<form
			class="auth-signup"
			class:invite={meta.signup_mode === 'invite'}
			novalidate
			onsubmit={submit}
		>
			<div class="auth-field su-user">
				<label for="signup-username">Username</label>
				<input
					id="signup-username"
					type="text"
					inputmode="text"
					autocomplete="username"
					autocapitalize="none"
					autocorrect="off"
					spellcheck="false"
					enterkeyhint="next"
					dir="auto"
					required
					readonly={unconfirmed}
					aria-invalid={errors.username ? 'true' : undefined}
					aria-describedby={describedBy('username', 'signup-username')}
					bind:value={username}
				/>
				<p class="auth-hint" id="signup-username-hint">
					3 to 30 letters, digits, underscores or dots.
				</p>
				{#if errors.username}
					<p class="auth-error" id="signup-username-error">{errors.username}</p>
				{/if}
			</div>

			<div class="auth-field su-pass">
				<label for="signup-password">Password</label>
				<div class="auth-password">
					<input
						id="signup-password"
						type={showPassword ? 'text' : 'password'}
						autocomplete="new-password"
						autocapitalize="none"
						autocorrect="off"
						spellcheck="false"
						enterkeyhint="next"
						required
						readonly={unconfirmed}
						aria-invalid={errors.password ? 'true' : undefined}
						aria-describedby={describedBy('password', 'signup-password')}
						bind:value={password}
					/>
					<button
						class="auth-secondary"
						type="button"
						aria-label="Show password"
						aria-controls="signup-password"
						aria-pressed={showPassword ? 'true' : 'false'}
						onclick={() => (showPassword = !showPassword)}
					>
						Show
					</button>
				</div>
				<p class="auth-hint" id="signup-password-hint">
					{PASSWORD_HINT} A long phrase is easy to remember.
				</p>
				{#if errors.password}
					<p class="auth-error" id="signup-password-error">{errors.password}</p>
				{/if}
			</div>

			<fieldset class="auth-field su-birth">
				<legend>Birth month</legend>
				<div class="auth-row">
					<div class="auth-field">
						<label for="signup-month">Month</label>
						<select
							id="signup-month"
							autocomplete="bday-month"
							disabled={unconfirmed}
							aria-invalid={errors.birth ? 'true' : undefined}
							aria-describedby={describedBy('birth', 'signup-birth')}
							bind:value={birthMonth}
						>
							<option value="">Choose</option>
							{#each MONTHS as name, i (name)}
								<option value={String(i + 1).padStart(2, '0')}>{name}</option>
							{/each}
						</select>
					</div>
					<div class="auth-field">
						<label for="signup-year">Year</label>
						<input
							id="signup-year"
							type="text"
							inputmode="numeric"
							autocomplete="bday-year"
							maxlength="4"
							enterkeyhint="next"
							readonly={unconfirmed}
							aria-invalid={errors.birth ? 'true' : undefined}
							bind:value={birthYear}
						/>
					</div>
				</div>
				<p class="auth-hint" id="signup-birth-hint">
					Month and year only. You need to be at least {meta.min_age} to sign up.
				</p>
				{#if errors.birth}
					<p class="auth-error" id="signup-birth-error">{errors.birth}</p>
				{/if}
			</fieldset>

			{#if meta.signup_mode === 'invite'}
				<div class="auth-field su-invite">
					<label for="signup-invite">Invite code</label>
					<input
						id="signup-invite"
						type="text"
						inputmode="text"
						autocomplete="off"
						autocapitalize="characters"
						autocorrect="off"
						spellcheck="false"
						enterkeyhint="next"
						dir="auto"
						required
						readonly={unconfirmed}
						aria-invalid={errors.invite ? 'true' : undefined}
						aria-describedby={describedBy('invite', 'signup-invite')}
						bind:value={inviteCode}
					/>
					<p class="auth-hint" id="signup-invite-hint">
						The code you were given, with or without hyphens.
					</p>
					{#if errors.invite}
						<p class="auth-error" id="signup-invite-error">{errors.invite}</p>
					{/if}
				</div>
			{/if}

			<div class="auth-field su-terms">
				<label class="auth-check" for="signup-terms">
					<input
						id="signup-terms"
						type="checkbox"
						required
						disabled={unconfirmed}
						aria-invalid={errors.terms ? 'true' : undefined}
						aria-describedby={describedBy('terms', 'signup-terms')}
						bind:checked={terms}
					/>
					I accept the terms
				</label>
				<p class="auth-hint" id="signup-terms-hint">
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
					<p class="auth-error" id="signup-terms-error">{errors.terms}</p>
				{/if}
			</div>

			<button class="auth-button su-submit" type="submit" disabled={busy || locked}>
				{busy ? 'Creating your account…' : unconfirmed ? 'Try again' : 'Create account'}
			</button>
		</form>

		<p class="auth-alt">
			<a href={resolve('/(auth)/passkey/signup')}>Sign up with a passkey instead</a>
		</p>
		<p class="auth-alt">Already signed up? <a href={resolve('/(auth)/login')}>Sign in</a></p>
	{/if}
</section>
