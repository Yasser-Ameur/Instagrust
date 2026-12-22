<script lang="ts">
	import { GENERIC } from '#lib/auth/errors.ts';
	import { IdentityChangeError } from '#lib/identity/change.ts';
	import { hoursWords, resetSessionHours } from '#lib/limits.ts';
	import StepUp from '../security/StepUp.svelte';
	import type { StepUpOffer } from '../security/stepup.ts';

	// The reset's proof (Accounts::step_up_for_reset): the password or a passkey step up, and one
	// unused recovery code from a session younger than the hours the server publishes (`hours`).
	// `young` null: the session's age
	// is not known, so the field is offered and may stay empty. What the user typed is kept when
	// the reset is refused, a 429 included.
	let {
		young,
		hours = resetSessionHours(),
		offer,
		onreset,
		oncancel
	}: {
		young: boolean | null;
		hours?: number | null;
		offer: StepUpOffer;
		onreset: (password: string | null, code: string | null) => Promise<void>;
		oncancel: () => void;
	} = $props();

	let code = $state('');
	// Set when the server answered that this session needs a code.
	let needed = $state(false);
	const required = $derived(young === true || needed);

	async function confirm(password: string | null): Promise<void> {
		const typed = code.trim();
		if (required && typed === '') {
			document.getElementById('reset-code')?.focus();
			throw new IdentityChangeError('code_needed');
		}
		try {
			await onreset(password, typed || null);
			code = '';
		} catch (e) {
			if (e instanceof IdentityChangeError && e.kind === 'code_needed') needed = true;
			throw e;
		}
	}
</script>

<div class="confirm">
	<h2 id="reset-confirm-title" tabindex="-1">Confirm the reset</h2>
	{#if young !== false || needed}
		<div class="auth-field">
			<label for="reset-code">Recovery code</label>
			<input
				id="reset-code"
				type="text"
				inputmode="text"
				autocomplete="one-time-code"
				autocapitalize="characters"
				autocorrect="off"
				spellcheck="false"
				enterkeyhint="next"
				dir="ltr"
				aria-describedby="reset-code-hint"
				bind:value={code}
			/>
			<p class="auth-hint" id="reset-code-hint">
				{required
					? 'A reset from this session needs one of your recovery codes.'
					: `Needed only if this session is ${hours === null ? 'recent' : `less than ${hoursWords(hours)} old`}.`}
				12 characters, with or without hyphens. The code is used up even if the reset then fails.
			</p>
		</div>
	{/if}
	<StepUp
		{offer}
		onconfirm={confirm}
		{oncancel}
		message={(e) => (e instanceof IdentityChangeError ? e.message : GENERIC)}
	/>
</div>

<style>
	h2 {
		margin: var(--space-4) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	h2:focus {
		outline: none;
	}
</style>
