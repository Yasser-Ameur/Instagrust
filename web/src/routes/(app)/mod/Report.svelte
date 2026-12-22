<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import type { PostView } from '#lib/api/types.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import { modApi, type ModInstant } from '#lib/mod/api.ts';
	import { Latest } from '#lib/latest.ts';
	import { PhotoHold } from '#lib/mod/instant_photo.svelte.ts';
	import { refusal } from '#lib/mod/messages.ts';
	import { sharedQueue, type Row } from '#lib/mod/queue.ts';
	import { canDecide } from '#lib/mod/access.ts';
	import { MOD_TEXT, REASONS, TARGET_WORDS, counts } from '#lib/mod/sentences.ts';
	import Content from './Content.svelte';
	import DecisionForm from './DecisionForm.svelte';
	import Inert from './Inert.svelte';
	import MapTarget from './MapTarget.svelte';

	// One report: what it says, the reported content as inert text, and the decision. The report
	// comes from the queue the list showed (the server has no route for one report); a page opened
	// cold reads queue pages until it finds it. A post is read again from the moderators' route, so
	// what the moderator judges is its current state.
	const queue = sharedQueue(me.value?.user.id ?? '');
	const id = $derived(page.params.id ?? '');
	let phase = $state<'loading' | 'ready' | 'missing' | 'failed'>('loading');
	let row = $state(null) as Row | null;
	let failure = $state('');
	let fresh = $state(null) as PostView | null;
	let freshInstant = $state(null) as ModInstant | null;
	let photo = $state(null) as PhotoHold | null;
	let decidedHere = $state(false);
	let goneNow = $state(false);
	let postNote = $state('');
	let heading: HTMLElement | undefined = $state();

	const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
	const shown = (iso: string): string => {
		const t = Date.parse(iso);
		return Number.isNaN(t) ? '' : when.format(t);
	};

	function sync(): void {
		row = queue.rows.find((r) => r.item.report.id === id) ?? null;
	}
	const stop = queue.subscribe(sync);
	onDestroy(stop);
	// The photo of an Instant lives only while its report is open: it is dropped when the
	// moderator leaves, and when the page goes into the back and forward cache.
	const latest = new Latest();
	function dropPhoto(): void {
		latest.cancel();
		photo?.drop();
		photo = null;
		freshInstant = null;
	}
	onDestroy(dropPhoto);
	onMount(() => {
		window.addEventListener('pagehide', dropPhoto);
		return () => window.removeEventListener('pagehide', dropPhoto);
	});

	async function open(): Promise<void> {
		const wanted = id;
		phase = 'loading';
		failure = '';
		if (!/^[0-9]{1,19}$/.test(id)) {
			phase = 'missing';
			return;
		}
		try {
			const found = await queue.find(id);
			if (wanted !== id) return;
			row = found;
			phase = found ? 'ready' : 'missing';
		} catch (e) {
			if (wanted !== id) return;
			failure = refusal(e, 'load').words;
			phase = 'failed';
			return;
		}
		const item = row?.item;
		dropPhoto();
		const mine = latest.start();
		if (item && item.report.target_type === 'instant' && item.report.target_id) {
			try {
				const found = await modApi.instant(item.report.target_id);
				if (wanted !== id || !latest.is(mine)) return;
				const { photo: bytes, ...view } = found;
				freshInstant = view;
				photo = new PhotoHold(bytes ?? null);
			} catch (e) {
				if (wanted !== id) return;
				const r = refusal(e, 'post');
				if (r.kind === 'not_found') goneNow = true;
				else postNote = r.words;
			}
		}
		if (item && item.report.target_type === 'post' && item.report.target_id) {
			try {
				const post = await modApi.post(item.report.target_id);
				if (wanted === id) fresh = post;
			} catch (e) {
				if (wanted !== id) return;
				const r = refusal(e, 'post');
				if (r.kind === 'not_found') goneNow = true;
				else postNote = r.words;
			}
		}
	}

	onMount(() => void open());

	async function mapped(): Promise<void> {
		await queue.reread(id);
		sync();
	}

	const item = $derived(row?.item ?? null);
	const target = $derived(freshInstant ?? fresh ?? item?.target ?? null);
	const gone = $derived(
		goneNow || (item !== null && item.report.target_id !== null && item.target === null)
	);
	const ids = $derived(item ? queue.reportIdsAbout(item) : []);
</script>

<svelte:head>
	<title>{MOD_TEXT.reportTitle} · {__PRODUCT_NAME__}</title>
</svelte:head>

<section class="report" aria-labelledby="report-title">
	<a class="back" href={resolve('/(app)/mod')}>{MOD_TEXT.back}</a>
	<h1 id="report-title" tabindex="-1" bind:this={heading}>{MOD_TEXT.reportTitle}</h1>
	{#if phase === 'loading'}
		<p class="note" role="status">{MOD_TEXT.loading}</p>
	{:else if phase === 'failed'}
		<p class="error" role="alert">{failure}</p>
		<button type="button" onclick={() => void open()}>{MOD_TEXT.tryAgain}</button>
	{:else if phase === 'missing' || !item}
		<p class="note" role="status">
			{queue.searchStopped ? MOD_TEXT.searchStopped : MOD_TEXT.notFoundReport}
		</p>
	{:else}
		{@const r = item.report}
		{#if row?.settled && !decidedHere}
			<p class="flag" role="status">{MOD_TEXT.settledNote}</p>
		{/if}
		<dl>
			<dt>{MOD_TEXT.reason}</dt>
			<dd>{REASONS[r.category] ?? r.category}</dd>
			<dt>{MOD_TEXT.source}</dt>
			<dd>{r.source === 'notice' ? MOD_TEXT.sourceNotice : MOD_TEXT.sourceReport}</dd>
			<dt>{MOD_TEXT.received}</dt>
			<dd><time datetime={r.created_at}>{shown(r.created_at)}</time></dd>
			<dt>{MOD_TEXT.content}</dt>
			<dd>{TARGET_WORDS[r.target_type] ?? ''}. {counts(item.open_reports_on_target)}.</dd>
			{#if r.source === 'notice'}
				<dt>{MOD_TEXT.address}</dt>
				<dd>
					{#if r.target_url}<Inert text={r.target_url} />{:else}{MOD_TEXT.noAddress}{/if}
				</dd>
			{/if}
			<dt>{MOD_TEXT.explanation}</dt>
			<dd>
				{#if r.explanation === ''}{MOD_TEXT.noExplanation}{:else}<Inert text={r.explanation} />{/if}
			</dd>
		</dl>
		{#if item.decided_by === 'admin'}<p class="flag">{MOD_TEXT.adminDecides}</p>{/if}
		{#if item.no_eligible_decider}<p class="flag">{MOD_TEXT.nobodyDecides}</p>{/if}
		{#if r.target_type === 'unknown'}
			<p class="note">{MOD_TEXT.notMapped}</p>
		{:else}
			<Content report={r} {target} missing={gone} {photo} />
			{#if postNote}<p class="note">{postNote}</p>{/if}
		{/if}
		{#if canDecide(item, me.value?.role)}
			{#key r.id}
				<DecisionForm
					{item}
					{gone}
					{ids}
					settled={row?.settled ?? false}
					ondecided={(done) => {
						queue.markDecided(done);
						void queue.refresh();
					}}
					ondone={(done) => {
						decidedHere = true;
						queue.markDecided(done);
					}}
				/>
			{/key}
		{:else}
			<p class="note" role="status">{MOD_TEXT.adminOnly}</p>
		{/if}
		{#if r.target_type === 'unknown'}
			<MapTarget report={r} onmapped={mapped} />
		{/if}
	{/if}
</section>

<style>
	.report {
		max-inline-size: 36rem;
		margin-inline: auto;
		padding: var(--space-5) var(--gutter);
	}
	.back {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		margin-block-end: var(--space-2);
		color: var(--text);
		font-weight: 600;
	}
	h1 {
		margin: 0 0 var(--space-3);
		font-size: var(--text-xl);
	}
	h1:focus {
		outline: none;
	}
	dl {
		margin: 0 0 var(--space-4);
	}
	dt {
		margin-block-start: var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	.note {
		margin: 0 0 var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.error,
	.flag {
		margin: 0 0 var(--space-3);
		color: var(--accent);
		font-weight: 600;
	}
	button {
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
