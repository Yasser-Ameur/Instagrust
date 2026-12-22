<script lang="ts">
	import '#lib/auth/forms.css';
	import { onDestroy, onMount, tick } from 'svelte';
	import { beforeNavigate } from '$app/navigation';
	import { storeErrorSentence, type StoreErrorKind } from '#lib/identity/store.ts';
	import {
		CODES_KEPT,
		LOSS_WARNING,
		SENSITIVE_WARNING,
		keyGroups,
		kitText,
		pickPositions,
		positionLabel,
		readbackCheck
	} from '#lib/identity/kit.ts';

	// The recovery kit (PRD R6): shown once, kept only in this component's memory, never in the
	// URL, history state or any storage. It asks for 4 characters of the key at random positions
	// before the user may continue, and asks before the page is left unconfirmed.
	let {
		username,
		recoveryCodes,
		recoveryKey,
		storeFailure = null,
		codesKept = false,
		onconfirmed
	}: {
		username: string;
		recoveryCodes: string[];
		recoveryKey: string;
		storeFailure?: StoreErrorKind | null;
		// The kit of a rotation or a reset: a new recovery key, the codes left as they were.
		codesKept?: boolean;
		onconfirmed: () => void;
	} = $props();

	const LEAVE_QUESTION =
		'You have not confirmed that you saved your recovery kit, and it will not be shown again. Leave anyway?';

	// Drawn once: the key does not change while the kit is shown.
	// svelte-ignore state_referenced_locally
	const positions = pickPositions(recoveryKey.length);
	let answers = $state(positions.map(() => ''));
	let wrong: boolean[] = $state(positions.map(() => false));
	let checkError = $state('');
	let status = $state('');
	let confirmed = $state(false);
	// Set when the page is hidden for good or comes back from the back-forward cache, so a kit
	// restored from that cache is no longer on screen.
	let wiped = $state(false);
	const blobUrls: string[] = [];

	const groups = $derived(keyGroups(recoveryKey));
	const text = $derived(kitText({ username, recoveryCodes, recoveryKey }));

	beforeNavigate((navigation) => {
		if (confirmed || wiped) return;
		// Closing or reloading the tab: the browser asks with its own words.
		if (navigation.type === 'leave') navigation.cancel();
		else if (!confirm(LEAVE_QUESTION)) navigation.cancel();
	});

	onMount(() => {
		const hide = () => (wiped = true);
		const show = (event: PageTransitionEvent) => {
			if (event.persisted) wiped = true;
		};
		addEventListener('pagehide', hide);
		addEventListener('pageshow', show);
		return () => {
			removeEventListener('pagehide', hide);
			removeEventListener('pageshow', show);
		};
	});

	onDestroy(() => {
		for (const url of blobUrls) URL.revokeObjectURL(url);
	});

	async function copy(): Promise<void> {
		try {
			await navigator.clipboard.writeText(text);
			status =
				'The kit is copied. Paste it somewhere safe, such as a password manager. Your clipboard keeps it until you copy something else.';
		} catch {
			status = 'Copying did not work here. Download the kit or write it down instead.';
		}
	}

	// A text file made in the browser: a Blob URL, no request leaves the page. The URL is revoked
	// when the kit goes away, so a slow download still finds it.
	function download(): void {
		const url = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }));
		blobUrls.push(url);
		const link = document.createElement('a');
		link.href = url;
		link.download = 'recovery-kit.txt';
		link.click();
		status = 'The kit is downloaded as recovery-kit.txt. Keep the file somewhere safe.';
	}

	async function check(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		const result = readbackCheck(recoveryKey, positions, answers);
		wrong = result.wrong;
		checkError = result.message;
		if (result.ok) {
			confirmed = true;
			onconfirmed();
			return;
		}
		await tick();
		document.getElementById(`kit-check-${wrong.indexOf(true)}`)?.focus();
	}
</script>

<section class="auth kit" aria-labelledby="kit-title">
	<h1 id="kit-title">Your recovery kit</h1>

	{#if wiped}
		<p class="auth-lead">The recovery kit is no longer on screen. It is shown only once.</p>
	{:else}
		<p class="auth-lead">
			Save these now. This kit is shown only once, and the app does not keep a copy.
		</p>

		{#if storeFailure}
			<p class="auth-alert">
				This browser could not keep your chat identity. {storeErrorSentence(storeFailure)} Your account
				is ready, and your recovery key restores the identity later, so saving the key matters even more.
			</p>
		{/if}

		<!-- A passkey sign up completed after a lost reply has no codes to show (DECISIONS Revision 33). -->
		{#if recoveryCodes.length > 0}
			<h2>Recovery codes</h2>
			<p class="auth-hint">Each code sets a new password once, if you forget yours.</p>
			<ol class="codes" dir="ltr">
				{#each recoveryCodes as code, i (i)}
					<li>{code}</li>
				{/each}
			</ol>
		{:else if codesKept}
			<p class="auth-hint">{CODES_KEPT}</p>
		{/if}

		<h2 id="kit-key-title">Recovery key</h2>
		<p class="auth-hint">
			It restores your chat identity on a new browser when no other device of yours can.
		</p>
		<ol class="groups" dir="ltr" aria-labelledby="kit-key-title">
			{#each groups as group, i (i)}
				<li>
					<span class="visually-hidden">{`Group ${i + 1}:`}</span>
					<span class="n" aria-hidden="true">{i + 1}</span>
					<span class="g">{group}</span>
				</li>
			{/each}
		</ol>

		<div class="actions">
			<button class="auth-secondary" type="button" onclick={copy}>Copy kit</button>
			<button class="auth-secondary" type="button" onclick={download}>
				Download as a text file
			</button>
		</div>
		<p class="auth-hint" aria-live="polite">{status}</p>

		<ul class="warnings">
			<li>{SENSITIVE_WARNING}</li>
			<li>{LOSS_WARNING}</li>
		</ul>

		<div class="check">
			<h2 id="kit-check-title">Check that you saved the key</h2>
			<p class="auth-hint" id="kit-check-hint">
				Type the character of your recovery key at each place below. Letters can be in either case.
				This key has no letters I, L, O or U.
			</p>
			<div id="kit-check-alert" role="alert">
				{#if checkError}<p class="auth-alert">{checkError}</p>{/if}
			</div>
			<form novalidate onsubmit={check} aria-labelledby="kit-check-title">
				<div class="checks">
					{#each positions as position, i (position)}
						<div class="auth-field">
							<span class="n badge" aria-hidden="true">{Math.floor(position / 4) + 1}</span>
							<label for="kit-check-{i}">{positionLabel(position)}</label>
							<input
								id="kit-check-{i}"
								type="text"
								inputmode="text"
								autocomplete="off"
								autocapitalize="characters"
								autocorrect="off"
								spellcheck="false"
								maxlength="1"
								enterkeyhint={i === positions.length - 1 ? 'go' : 'next'}
								dir="ltr"
								aria-invalid={wrong[i] ? 'true' : undefined}
								aria-describedby="kit-check-hint"
								bind:value={answers[i]}
							/>
						</div>
					{/each}
				</div>
				<button class="auth-button" type="submit">I saved my kit, continue</button>
			</form>
		</div>
	{/if}
</section>

<style>
	.kit {
		max-width: 36rem;
	}
	h2 {
		margin: var(--space-5) 0 var(--space-1);
		font-size: var(--text-lg);
	}
	/* A column holds a whole code at the codes' own size, and never more than the width there is:
	   at 200 percent zoom on a phone a code wraps after a hyphen instead of running off screen. */
	.codes {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(15ch, 100%), 1fr));
		gap: var(--space-2) var(--space-4);
		margin: var(--space-3) 0 0;
		padding-inline-start: 2.5em;
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: var(--text-lg);
	}
	.codes li {
		overflow-wrap: anywhere;
	}
	.groups {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: var(--space-2);
		margin: var(--space-3) 0;
		padding: 0;
		list-style: none;
	}
	@media (min-width: 480px) {
		.groups {
			grid-template-columns: repeat(4, minmax(0, 1fr));
		}
	}
	/* A group needs about 90 px; below that three, then two, do not fit (200 percent zoom on a
	   phone), and the groups take fewer columns rather than run off screen. */
	@media (max-width: 314.98px) {
		.groups {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
	}
	@media (max-width: 217.98px) {
		.groups {
			grid-template-columns: minmax(0, 1fr);
		}
	}
	.groups li {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding: var(--space-2);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
	}
	.n {
		min-inline-size: 1.75em;
		color: var(--text-muted);
		font-size: var(--text-sm);
		font-variant-numeric: tabular-nums;
		text-align: end;
	}
	.g {
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: 1.125rem;
		letter-spacing: 0.04em;
	}
	.badge {
		align-self: flex-start;
		min-inline-size: 2em;
		padding: 0 var(--space-2);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		text-align: center;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	.warnings {
		margin: var(--space-4) 0;
		padding-inline-start: var(--space-5);
		font-weight: 600;
	}
	.checks {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(9rem, 1fr));
		gap: 0 var(--space-3);
	}
	/* In a short window (the short screen class of the shell, window_size.ts) the letters to check
	   share one row, right above the button they send. */
	:global(:root.short-screen) .checks {
		grid-template-columns: none;
		grid-auto-flow: column;
		grid-auto-columns: minmax(0, 1fr);
	}

	/* On paper: the kit only, in black on white, without the buttons and the check. */
	@media print {
		:global(body *) {
			visibility: hidden;
		}
		.kit,
		.kit :global(*) {
			visibility: visible;
			color: #000;
			background: #fff;
		}
		.kit {
			position: absolute;
			inset-block-start: 0;
			inset-inline-start: 0;
			max-width: none;
		}
		.actions,
		.check,
		.kit [aria-live] {
			display: none;
		}
		.groups li {
			border-color: #000;
		}
		.codes {
			grid-template-columns: repeat(2, max-content);
			column-gap: 4em;
		}
	}
</style>
