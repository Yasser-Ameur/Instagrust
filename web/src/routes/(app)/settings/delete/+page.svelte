<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import '#lib/auth/forms.css';
	import { requestDeletion } from '#lib/account/api.ts';
	import { noteScheduled } from '#lib/account/scheduled.svelte.ts';
	import {
		DELETE_WORDS,
		deletionFailure,
		erasureLine,
		graceLead,
		graceWaitTitle,
		keptItems,
		usernameMatches
	} from '#lib/account/words.ts';
	import { keptMeta, refreshMeta, refreshMetaWhenVisible } from '#lib/meta.ts';
	import { rankConfigured } from '#lib/legal/tokens.ts';
	import type { Meta, PasskeyView } from '#lib/api/types.ts';
	import { me, setMe } from '#lib/auth/session.svelte.ts';
	import { clearKeyWarning } from '#lib/chat/own_key.svelte.ts';
	import { passkeySupported } from '../../../(auth)/passkey/webauthn.ts';
	import { listPasskeys } from '../security/security.ts';
	import StepUp from '../security/StepUp.svelte';
	import { clearSteppedUp, stepUpOffer } from '../security/stepup.ts';

	// Delete your account (PRD R49). The one destructive screen of the app: it says what will happen,
	// asks for the username, then for the step up (the password, or a passkey), and only then sends
	// DELETE /me. The server ends every session when it answers, so the date it promised goes to the
	// sign in page, which says it once.
	let typed = $state('');
	let mismatch = $state(false);
	let step: 'form' | 'confirm' = $state('form');
	let passkeys = $state<PasskeyView[] | null>(null);
	// The wait the server uses, from GET /meta. Until it answers, or if it does not, the screen keeps
	// its wording without a date.
	let graceDays = $state<number | null>(null);
	// The days the files of learned ranking are kept, only where the operator configured it.
	const itemsOf = (part: { items: readonly string[] }, days: number | null): readonly string[] =>
		part === DELETE_WORDS.kept ? keptItems(days) : part.items;
	function rankDaysOf(meta: Meta | null | undefined): number | null {
		return rankConfigured(meta) ? (meta?.rank_records_days ?? null) : null;
	}
	let rankDays = $state<number | null>(rankDaysOf(keptMeta()));

	const username = $derived(me.value?.user.username ?? '');
	const offer = $derived(
		stepUpOffer(me.value ?? { has_password: false }, passkeys?.length ?? 0, passkeySupported())
	);

	const erasureSentence = $derived(erasureLine(graceDays, new Date()));

	onMount(() => {
		const read = (meta: Meta | null) => {
			graceDays = meta?.deletion_grace_days ?? null;
			rankDays = rankDaysOf(meta);
		};
		void refreshMeta().then(read);
		listPasskeys().then(
			(items) => (passkeys = items),
			() => (passkeys = [])
		);
		return refreshMetaWhenVisible(read);
	});

	async function next(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (!usernameMatches(typed, username)) {
			mismatch = true;
			await tick();
			document.getElementById('delete-username')?.focus();
			return;
		}
		mismatch = false;
		step = 'confirm';
	}

	// What the step up prompt runs. A failure it throws is told with `deletionFailure`.
	async function confirm(password: string | null): Promise<void> {
		const done = await requestDeletion(typed, password);
		noteScheduled(done.purge_at);
		clearSteppedUp();
		// To the sign in page first, so the signed in layout, which would send the visitor there with
		// this page as the way back, is already gone when the session is dropped.
		await goto(resolve('/(auth)/login'), { replaceState: true });
		clearKeyWarning();
		setMe(null);
	}
</script>

<svelte:head>
	<title>{DELETE_WORDS.title} · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="auth" aria-labelledby="delete-title">
	<h1 id="delete-title">{DELETE_WORDS.title}</h1>
	<p class="auth-lead">{graceLead(graceDays)}</p>
	{#if erasureSentence}<p class="erase-date" role="status">
			<strong>{erasureSentence}</strong>
		</p>{/if}

	<p>{DELETE_WORDS.exportFirst}</p>
	<p class="links">
		<a class="auth-link" href={resolve('/(app)/settings/export')}>{DELETE_WORDS.exportLink}</a>
		<a class="auth-link" href={resolve('/legal/[page]', { page: 'privacy' })}>
			{DELETE_WORDS.privacyLink}
		</a>
	</p>

	{#each [DELETE_WORDS.now, DELETE_WORDS.wait, DELETE_WORDS.erased, DELETE_WORDS.kept, DELETE_WORDS.chats] as part (part.title)}
		<h2>{part === DELETE_WORDS.wait ? graceWaitTitle(graceDays) : part.title}</h2>
		<ul>
			{#each itemsOf(part, rankDays) as item (item)}<li>{item}</li>{/each}
		</ul>
	{/each}

	<h2>{DELETE_WORDS.confirm.title}</h2>
	{#if step === 'form'}
		<form novalidate onsubmit={next}>
			<div class="auth-field">
				<label for="delete-username">{DELETE_WORDS.confirm.label}</label>
				<input
					id="delete-username"
					type="text"
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck="false"
					enterkeyhint="next"
					aria-describedby="delete-username-hint delete-username-error"
					aria-invalid={mismatch ? 'true' : undefined}
					bind:value={typed}
				/>
				<p class="auth-hint" id="delete-username-hint">{DELETE_WORDS.confirm.hint(username)}</p>
				<div id="delete-username-error" role="alert">
					{#if mismatch}<p class="auth-error">{DELETE_WORDS.confirm.mismatch}</p>{/if}
				</div>
			</div>
			<button class="danger" type="submit">{DELETE_WORDS.confirm.go}</button>
		</form>
	{:else}
		<p class="auth-hint">{DELETE_WORDS.confirm.stepUpNotice(username)}</p>
		<StepUp
			{offer}
			idBase="delete-step-up"
			notice=""
			onconfirm={confirm}
			oncancel={() => (step = 'form')}
			message={deletionFailure}
			confirmLabel={DELETE_WORDS.confirm.confirmLabel}
			passkeyLabel={DELETE_WORDS.confirm.passkeyLabel}
		/>
	{/if}

	<p class="auth-alt">
		<a href={resolve('/(app)/settings/security')}>Back to security settings</a>
	</p>
</section>

<style>
	h2 {
		margin: var(--space-5) 0 var(--space-2);
		font-size: var(--text-lg);
	}
	ul {
		margin: 0 0 var(--space-3);
		padding-inline-start: var(--space-5);
	}
	li + li {
		margin-block-start: var(--space-1);
	}
	p {
		margin-block: 0 var(--space-3);
	}
	.links {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1) var(--space-4);
	}
	/* The one destructive control: outlined and heavy in the accent colour, unlike every button of
	   the settings, which are filled or plain. */
	.danger {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: var(--space-2) var(--space-4);
		border: 2px solid var(--accent);
		border-radius: var(--radius-sm);
		background: var(--bg);
		color: var(--accent);
		font: inherit;
		font-weight: 700;
		cursor: pointer;
	}
</style>
