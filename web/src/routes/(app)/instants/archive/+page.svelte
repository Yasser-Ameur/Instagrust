<script lang="ts">
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import PageBar from '#lib/components/PageBar.svelte';
	import { loadArchive, type OwnInstant } from '#lib/instants/client.ts';
	import { failureSentence } from '#lib/instants/failure.ts';
	import { WORDS } from '#lib/instants/words.ts';
	import { keptMeta, loadMeta } from '#lib/meta.ts';
	import { network } from '#lib/online.svelte.ts';

	// Your instants: what you sent, newest first, with the state of each, how many opened it and
	// how many reacted. Kept for instants.archive_days, which the server publishes.
	let items: OwnInstant[] = $state.raw([]);
	let next: string | null = $state(null);
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let more = $state(false);
	let failure = $state('');
	let days = $state(keptMeta()?.instants_archive_days ?? 0);
	let evidence = $state<number | null>(keptMeta()?.retention?.evidence_days ?? null);

	async function load(cursor: string | null): Promise<void> {
		more = cursor !== null;
		if (!more) phase = 'loading';
		try {
			const page = await loadArchive(cursor);
			items = cursor ? [...items, ...page.items] : page.items;
			next = page.next_cursor;
			phase = 'ready';
			failure = '';
		} catch (e) {
			failure = failureSentence(e);
			if (!cursor) phase = 'failed';
		} finally {
			more = false;
		}
	}

	onMount(() => {
		void load(null);
		void loadMeta().then((m) => {
			days = m?.instants_archive_days ?? days;
			evidence = m?.retention?.evidence_days ?? evidence;
		});
	});

	const when = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
</script>

<svelte:head><title>{WORDS.yours} · {__PRODUCT_NAME__}</title></svelte:head>

<PageBar heading back={resolve('/(app)/instants')} title={WORDS.yours} />
{#if days > 0}<p class="note">{WORDS.retention(days, evidence)}</p>{/if}
{#if !network.online}<p class="note" role="status">{WORDS.offline}</p>{/if}

{#if phase === 'loading'}
	<p class="note" role="status">{WORDS.loading}</p>
{:else if phase === 'failed'}
	<p class="note" role="alert">{failure || WORDS.loadFailed}</p>
	<button type="button" class="more" onclick={() => void load(null)}>{WORDS.retry}</button>
{:else if items.length === 0}
	<p class="note">{WORDS.archiveEmpty}</p>
{:else}
	<ul>
		{#each items as item (item.id)}
			<li>
				<a href={resolve('/(app)/instants/archive/[id]', { id: item.id })}>
					<span class="state">{WORDS.states[item.state] ?? item.state}</span>
					<span class="when">{when.format(new Date(item.created_at))}</span>
					{#if item.caption}<span class="caption" dir="auto">{item.caption}</span>{/if}
					<span class="counts">
						{item.opened_count > 0
							? WORDS.archiveOpened(item.opened_count)
							: WORDS.archiveNotOpened}
						{#if item.reaction_count > 0}, {WORDS.reactions(item.reaction_count)}{/if}
					</span>
				</a>
			</li>
		{/each}
	</ul>
	{#if failure}<p class="note" role="alert">{failure}</p>{/if}
	{#if next}
		<button type="button" class="more" disabled={more} onclick={() => void load(next)}>
			Show more
		</button>
	{/if}
{/if}

<style>
	.note {
		margin: var(--space-2) 0;
		padding: 0 var(--gutter);
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	a {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-block-size: 4.5rem;
		padding: var(--space-2) var(--gutter);
		border-block-end: 1px solid var(--hairline);
		color: var(--text);
		text-decoration: none;
		overflow-wrap: anywhere;
	}
	.state {
		font-weight: 600;
	}
	.when,
	.counts {
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.more {
		display: flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		margin: var(--space-3) auto;
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--placeholder);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	a:focus-visible,
	button:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: -2px;
	}
</style>
