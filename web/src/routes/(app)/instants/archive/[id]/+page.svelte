<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import Avatar from '#lib/components/Avatar.svelte';
	import ConfirmDialog from '#lib/components/ConfirmDialog.svelte';
	import PageBar from '#lib/components/PageBar.svelte';
	import {
		erase,
		loadDetail,
		loadOwnPhoto,
		photoUrl,
		unsend,
		type InstantDetail
	} from '#lib/instants/client.ts';
	import { failureSentence } from '#lib/instants/failure.ts';
	import { WORDS, reactionOf } from '#lib/instants/words.ts';
	import { Latest } from '#lib/latest.ts';
	import { keptMeta, loadMeta } from '#lib/meta.ts';
	import { network } from '#lib/online.svelte.ts';

	// One instant you sent: its photo, its state, who opened it and when, and what they reacted.
	// You can unsend it until the recipients' 24 hours end and delete it from here at any time.
	const id = $derived(page.params.id ?? '');
	let detail = $state<InstantDetail | null>(null);
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let failure = $state('');
	let ask = $state<'' | 'unsend' | 'delete'>('');
	let busy = $state(false);
	// The days a reported photo is kept, as the server publishes them, for the sentence of Delete.
	let evidence = $state<number | null>(keptMeta()?.retention?.evidence_days ?? null);

	// The photo comes from its own no-store answer and lives here as one object URL, revoked when
	// the page is left or goes into the back and forward cache. It has no address of its own.
	let photo = $state('');
	let photoState = $state<'loading' | 'shown' | 'none'>('loading');

	// A read that is still under way when the photo is dropped, or the page is left, makes no
	// object URL: nothing would be left to revoke it.
	const latest = new Latest();

	function dropPhoto(): void {
		latest.cancel();
		if (photo) URL.revokeObjectURL(photo);
		photo = '';
	}

	async function loadPhoto(): Promise<void> {
		dropPhoto();
		const mine = latest.start();
		photoState = 'loading';
		try {
			const bytes = await loadOwnPhoto(id);
			if (!latest.is(mine)) return;
			photo = photoUrl(bytes);
			photoState = 'shown';
		} catch {
			if (latest.is(mine)) photoState = 'none';
		}
	}

	async function load(): Promise<void> {
		try {
			detail = await loadDetail(id);
			phase = 'ready';
			failure = '';
			void loadPhoto();
		} catch (e) {
			failure = failureSentence(e);
			phase = 'failed';
		}
	}
	onMount(() => {
		void load();
		void loadMeta().then((m) => (evidence = m?.retention?.evidence_days ?? evidence));
		const hide = () => dropPhoto();
		const show = (e: PageTransitionEvent) => {
			if (e.persisted) void loadPhoto();
		};
		window.addEventListener('pagehide', hide);
		window.addEventListener('pageshow', show);
		return () => {
			window.removeEventListener('pagehide', hide);
			window.removeEventListener('pageshow', show);
		};
	});
	onDestroy(dropPhoto);

	async function confirmed(): Promise<void> {
		const what = ask;
		ask = '';
		busy = true;
		try {
			if (what === 'unsend') {
				await unsend(id);
				await load();
			} else if (what === 'delete') {
				await erase(id);
				await goto(resolve('/(app)/instants/archive'));
			}
		} catch (e) {
			failure = failureSentence(e);
		} finally {
			busy = false;
		}
	}

	const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
</script>

<svelte:head><title>{WORDS.yours} · {__PRODUCT_NAME__}</title></svelte:head>

<PageBar back={resolve('/(app)/instants/archive')} title={WORDS.yours} />

<main class="page">
	{#if !network.online}<p role="status">{WORDS.offline}</p>{/if}
	{#if phase === 'loading'}
		<p role="status">{WORDS.loading}</p>
	{:else if phase === 'failed'}
		<p role="alert">{failure || WORDS.loadFailed}</p>
		<button type="button" onclick={() => void load()}>{WORDS.retry}</button>
	{:else if detail}
		<h1>{WORDS.states[detail.state] ?? detail.state}</h1>
		<p class="meta">{when.format(new Date(detail.created_at))}</p>
		{#if photo}
			<img class="photo" src={photo} alt={detail.caption || 'Your Instant'} />
		{:else if photoState === 'loading'}
			<p class="meta" role="status">{WORDS.photoLoading}</p>
		{:else}
			<p class="meta">{WORDS.photoUnavailable}</p>
		{/if}
		{#if detail.caption}<p dir="auto">{detail.caption}</p>{/if}
		<p role="alert" class="problem">{failure}</p>
		<div class="row">
			{#if detail.state === 'sent' || detail.state === 'expired'}
				<button type="button" disabled={busy} onclick={() => (ask = 'unsend')}>
					{WORDS.unsend}
				</button>
			{/if}
			<button type="button" disabled={busy} onclick={() => (ask = 'delete')}>{WORDS.delete}</button>
		</div>
		<h2>{WORDS.whoOpened}</h2>
		{#if detail.opens.length === 0}
			<p class="meta">{WORDS.nobodyOpened}</p>
		{:else}
			<ul>
				{#each detail.opens as o (o.user.id)}
					<li>
						<Avatar user={o.user} size={32} />
						<span class="who">
							<bdi>{o.user.display_name || o.user.username}</bdi>
							<span class="meta">{when.format(new Date(o.opened_at))}</span>
						</span>
						{#if reactionOf(o.reaction)}
							{@const r = reactionOf(o.reaction)!}
							<span class="reaction" role="img" aria-label={r.name}>{r.symbol}</span>
						{/if}
					</li>
				{/each}
			</ul>
			{#if detail.opens_truncated}<p class="meta">{WORDS.truncated}</p>{/if}
		{/if}
	{/if}
</main>

{#if ask}
	<ConfirmDialog
		title={ask === 'unsend' ? WORDS.unsend : WORDS.delete}
		sentence={ask === 'unsend' ? WORDS.unsendConfirm : WORDS.deleteConfirm(evidence)}
		action={ask === 'unsend' ? WORDS.unsend : WORDS.delete}
		onclose={() => (ask = '')}
		onconfirm={() => void confirmed()}
	/>
{/if}

<style>
	.page {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: 0 var(--gutter);
		max-inline-size: var(--column);
		overflow-wrap: anywhere;
	}
	h1,
	h2 {
		margin: 0;
		font-size: var(--text-lg);
	}
	h2 {
		margin-block-start: var(--space-3);
		font-size: var(--text-base);
	}
	.meta {
		margin: 0;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.problem {
		margin: 0;
		color: var(--accent);
	}
	.photo {
		inline-size: 100%;
		max-block-size: 60dvh;
		object-fit: contain;
		border-radius: var(--radius);
		background: var(--placeholder);
	}
	.row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: var(--touch);
		padding-block: var(--space-1);
	}
	.who {
		display: flex;
		flex-direction: column;
		flex: 1;
		min-inline-size: 0;
	}
	.reaction {
		font-size: 1.5rem;
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	button:disabled {
		opacity: 0.6;
	}
	button:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: 2px;
	}
</style>
