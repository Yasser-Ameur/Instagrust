<script lang="ts">
	import { onMount } from 'svelte';
	import type { Meta } from '#lib/api/types.ts';
	import { TERMS_FEED_HREF } from '#lib/feed/modes.ts';
	import { duration, rankConfigured, stage2On } from '#lib/legal/tokens.ts';
	import { keptMeta, refreshMeta, refreshMetaWhenVisible } from '#lib/meta.ts';

	// The first run explanation of the ranked mode (PRD R26), shown once per account the first
	// time a page is served ranked (modes.ts, claimIntro). The words hold for ranking as it is
	// built (DESIGN 4.7.3, 4.8.2). The one span of days it names, the 30 days of the author
	// counts, is fixed in the code of sn-events and not set by the operator; a test reads that code
	// (lib/legal/ui_figures.test.ts). What a ranked page records is listed whole; views and actions are said only of
	// the feed, where the app reports them. It is a modal dialog in the top layer, at the foot of
	// the screen on a phone, so its arrival moves nothing on the page; Got it and Escape close it.
	// What learned ranking changes is said only where the server says it is configured (GET /meta),
	// with the days it publishes, and that a model orders the feeds only while the server says one
	// does: with its files missing or past those days the feed is newest first and Reels are popular.
	// The profile is made from the posts a person watched to the end, liked, commented on or shared
	// (crates/sn-eval). While no model is in use the feed is the plain one and Ranked keeps no record
	// about the person, only hourly totals, so the record sentences are shown only where records are
	// made.
	let { onclose, meta = keptMeta() }: { onclose: () => void; meta?: Meta | null } = $props();
	// What the server says now: read again when the explanation is shown, so a model that aged out
	// while the tab stayed open is not described as in use.
	let again: Meta | null = $state(null);
	const current = $derived(again ?? meta);
	const days = $derived(
		rankConfigured(current) && typeof current?.rank_records_days === 'number'
			? duration(current.rank_records_days)
			: null
	);
	const inUse = $derived(days !== null && stage2On(current));
	const recorded = $derived(days === null || inUse);

	let dialog: HTMLDialogElement | undefined = $state();
	let done: HTMLButtonElement | undefined = $state();

	// Focus starts on Got it, not on the link before it, and the text opens at its top: a focus that
	// scrolled to the button would show the foot of a long text first.
	onMount(() => {
		dialog?.showModal();
		done?.focus({ preventScroll: true });
		if (dialog) dialog.scrollTop = 0;
		void refreshMeta().then((answer) => (again = answer));
		return refreshMetaWhenVisible((answer) => (again = answer));
	});
</script>

<dialog class="intro" aria-labelledby="intro-title" bind:this={dialog} onclose={() => onclose()}>
	<h2 id="intro-title">Ranked is on</h2>
	{#if inUse}
		<p>
			Ranked is the default for adults. On your feed it puts recent posts by people you follow
			first, ordered by a model trained on the records described below, then older posts by time. On
			Reels it orders recent public reels the same way, and can add reels close to a profile made
			from the posts you watched to the end, liked, commented on or shared.
		</p>
	{:else if days}
		<p>
			Ranked is the default for adults. This instance is set up to order with a model, and no model
			is in use now, so your feed shows the newest posts first and your Reels are ordered by likes,
			comments, completed views and age.
		</p>
	{:else}
		<p>
			Ranked is the default for adults. On your feed it puts recent posts by people you follow
			first, ordered by their likes, comments and completed views and by how new they are, then
			older posts by time. On Reels it orders recent public reels the same way.
		</p>
	{/if}
	<p>
		{#if recorded}
			While you use Ranked, the app keeps a record of each post it shows you: when, its place in the
			list, the score it was given, its age, its counts, its kind, the length of its caption, how
			many followers its author has, whether you follow that author, and how many of the author's
			posts you liked or commented on from Ranked in the last 30 days. On your feed it also records
			your views of those posts and what you do with them there: likes, comments, shares and marks
			of not interested.
			{#if inUse}
				The record is kept to rank your feed and Reels with the model and to train later versions of
				it.
			{:else}
				The record is kept to train later versions of the ranking.
			{/if}
		{:else}
			While no model is in use, Ranked keeps no records about you, only hourly totals counted over
			everyone.
		{/if}
		{#if days}
			The model files, the profile made from the posts you watched and the training files made from
			the records are kept by the operator for at most {days} from when they were built. Erasing your
			account leaves you out of the next rebuild; until then the server may still hold your profile, and
			it stops using every file at most {days} after they were built.
		{/if}
	</p>
	<p>
		Newest first on your feed and Popular on Reels keep no record about you, only hourly totals
		counted over everyone.
		{#if inUse}
			Popular orders reels by likes, comments, completed views and age and uses no records about
			you.
		{:else}
			Popular shows the same reels in the same order as Ranked.
		{/if}
		Use the switch at the top of your feed and of Reels to change at any time.
	</p>
	<div class="acts">
		<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the terms page is a fixed path of the app, which has no base path -->
		<a href={TERMS_FEED_HREF}>How feeds work</a>
		<form method="dialog">
			<button type="submit" bind:this={done}>Got it</button>
		</form>
	</div>
</dialog>

<style>
	.intro {
		inline-size: min(100% - 2 * var(--gutter), var(--column));
		max-block-size: calc(100dvh - 2 * var(--space-4));
		margin: auto auto max(var(--space-4), env(safe-area-inset-bottom));
		padding: var(--space-4) var(--space-4) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius);
		background: var(--surface);
		color: var(--text);
		overflow-y: auto;
		overscroll-behavior: contain;
	}
	@media (min-width: 640px) {
		.intro {
			margin: auto;
		}
	}
	.intro::backdrop {
		background: var(--scrim);
	}
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	p {
		margin: 0 0 var(--space-3);
	}
	.acts {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2) var(--space-4);
	}
	.acts a {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
	}
	form {
		margin: 0;
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--text);
		color: var(--bg);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
