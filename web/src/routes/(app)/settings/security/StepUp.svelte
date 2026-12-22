<script lang="ts">
	import { tick } from 'svelte';
	import { GENERIC } from '#lib/auth/errors.ts';
	import { NO_WAY_TO_CONFIRM, stepUpMessage } from './messages.ts';
	import { stepUpWithPasskey, type StepUpOffer } from './stepup.ts';

	// The step up prompt: a passkey when the user has one this browser can use, and the password
	// when they have one. `onconfirm` runs the change with the password, or with null after the
	// passkey step up; what it throws is told with `message`.
	let {
		offer,
		idBase = 'step-up',
		notice = '',
		onconfirm,
		oncancel = () => {},
		showCancel = true,
		message = () => GENERIC,
		confirmLabel = 'Confirm with password',
		passkeyLabel = 'Use a passkey'
	}: {
		offer: StepUpOffer;
		// The prefix of the ids in the prompt; a page that mounts two prompts gives each its own.
		idBase?: string;
		notice?: string;
		onconfirm: (password: string | null) => Promise<void>;
		oncancel?: () => void;
		// False where the page around the prompt already has the one control that goes back.
		showCancel?: boolean;
		message?: (failure: unknown) => string;
		// What the two buttons say, for a change that is more than a setting.
		confirmLabel?: string;
		passkeyLabel?: string;
	} = $props();

	let password = $state('');
	let show = $state(false);
	let busy = $state(false);
	let failure = $state('');

	async function run(step: () => Promise<string | null>, words: (e: unknown) => string) {
		if (busy) return;
		busy = true;
		failure = '';
		let typed: string | null;
		try {
			typed = await step();
		} catch (e) {
			failure = words(e);
			busy = false;
			await tick();
			document.getElementById(`${idBase}-alert`)?.focus();
			return;
		}
		try {
			await onconfirm(typed);
			password = '';
		} catch (e) {
			failure = message(e);
			await tick();
			document.getElementById(`${idBase}-alert`)?.focus();
		} finally {
			busy = false;
		}
	}

	function withPasskey(): Promise<void> {
		return run(async () => {
			await stepUpWithPasskey();
			return null;
		}, stepUpMessage);
	}

	function withPassword(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (password === '') {
			failure = 'Enter your password.';
			document.getElementById(`${idBase}-password`)?.focus();
			return Promise.resolve();
		}
		return run(async () => password, message);
	}
</script>

<div class="step-up" role="group" aria-labelledby="{idBase}-title">
	<h3 id="{idBase}-title">Confirm it is you</h3>
	<div id="{idBase}-alert" role="alert" tabindex="-1">
		{#if failure || notice}<p class="auth-alert">{failure || notice}</p>{/if}
	</div>
	{#if !offer.password && !offer.passkey}
		<p class="auth-hint">{NO_WAY_TO_CONFIRM}</p>
	{/if}
	{#if offer.passkey}
		<button class="auth-button" type="button" disabled={busy} onclick={withPasskey}>
			{passkeyLabel}
		</button>
	{/if}
	{#if offer.password}
		<form novalidate onsubmit={withPassword}>
			<div class="auth-field">
				<label for="{idBase}-password">Your password</label>
				<div class="auth-password">
					<input
						id="{idBase}-password"
						type={show ? 'text' : 'password'}
						autocomplete="current-password"
						autocapitalize="none"
						autocorrect="off"
						spellcheck="false"
						enterkeyhint="done"
						bind:value={password}
					/>
					<button
						class="auth-secondary"
						type="button"
						aria-label="Show password"
						aria-controls="{idBase}-password"
						aria-pressed={show ? 'true' : 'false'}
						onclick={() => (show = !show)}
					>
						Show
					</button>
				</div>
			</div>
			<button class="auth-button" type="submit" disabled={busy}>{confirmLabel}</button>
		</form>
	{/if}
	{#if showCancel}
		<button class="auth-secondary cancel" type="button" disabled={busy} onclick={oncancel}>
			Cancel
		</button>
	{/if}
</div>

<style>
	.step-up {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		margin: var(--space-3) 0;
		padding: var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
	}
	h3 {
		margin: 0;
		font-size: var(--text-lg);
	}
	form {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}
	.auth-field {
		margin: 0;
	}
	.cancel {
		align-self: flex-start;
	}
</style>
