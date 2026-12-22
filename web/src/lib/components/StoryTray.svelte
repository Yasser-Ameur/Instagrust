<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { api } from '#lib/api/client.ts';
	import type { StoryTrayEntry } from '#lib/api/types.ts';
	import Avatar from './Avatar.svelte';

	// The story tray (DESIGN 4.4.3: GET /stories/tray): a row of the followed users with a story,
	// newest first, each a link to their stories, after a first cell that makes a story. The row
	// has one height from its first paint whatever it holds, so the page below it never moves
	// when the tray arrives, and it scrolls sideways inside itself.

	let entries: StoryTrayEntry[] = $state.raw([]);
	let phase = $state<'loading' | 'ready' | 'failed'>('loading');
	let controller: AbortController | null = null;

	const number = new Intl.NumberFormat('en-US');

	async function load(): Promise<void> {
		controller?.abort();
		const c = (controller = new AbortController());
		phase = 'loading';
		try {
			entries = await api<StoryTrayEntry[]>('GET', '/stories/tray', undefined, {
				signal: c.signal
			});
			phase = 'ready';
		} catch {
			if (!c.signal.aborted) phase = 'failed';
		}
	}

	onMount(() => void load());
	onDestroy(() => controller?.abort());
</script>

<section class="tray" aria-labelledby="tray-title">
	<h2 id="tray-title" class="visually-hidden">Stories</h2>
	<ul>
		<li>
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a fixed path of the app, which has no base path -->
			<a class="cell" href="/new/capture?kind=story">
				<span class="ring add" aria-hidden="true">
					<svg viewBox="0 0 24 24"><path d="M12 5v14M5 12h14" /></svg>
				</span>
				<span class="name">Your story</span>
			</a>
		</li>
		{#each entries as entry (entry.user.id)}
			<li>
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the path is built from a user id the server sent, and the app has no base path -->
				<a class="cell" href="/stories/{encodeURIComponent(entry.user.id)}">
					<span class="ring"><Avatar user={entry.user} size={56} /></span>
					<span class="name"><bdi>{entry.user.username}</bdi></span>
					<span class="visually-hidden">
						, {number.format(entry.story_count)}
						{entry.story_count === 1 ? 'story' : 'stories'}
					</span>
				</a>
			</li>
		{/each}
		{#if phase === 'loading'}
			<li class="note"><p role="status">Loading stories</p></li>
		{:else if phase === 'failed'}
			<li class="note" role="alert">
				<p>Stories could not be loaded.</p>
				<button type="button" onclick={load}>Try again</button>
			</li>
		{:else if entries.length === 0}
			<li class="note"><p>No stories from people you follow.</p></li>
		{/if}
	</ul>
</section>

<style>
	.tray {
		/* Its own width never widens the page: the row scrolls inside it. */
		contain: inline-size;
		min-inline-size: 0;
		block-size: 104px;
		margin: 0 0 var(--space-3);
		border-block-end: 1px solid var(--border);
	}
	/* Positioned, so the visually hidden counts stay inside the scrolling row. */
	ul {
		position: relative;
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		block-size: 100%;
		margin: 0;
		padding: var(--space-2) var(--gutter);
		overflow-x: auto;
		overscroll-behavior-x: contain;
		list-style: none;
		scrollbar-width: none;
	}
	li {
		flex: none;
	}
	.cell {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-1);
		inline-size: 72px;
		color: var(--text);
		text-decoration: none;
	}
	.ring {
		display: grid;
		place-items: center;
		inline-size: 64px;
		block-size: 64px;
		border: 2px solid var(--accent);
		border-radius: 50%;
	}
	.add {
		border-style: dashed;
		border-color: var(--border);
		color: var(--text-muted);
	}
	.add svg {
		inline-size: 24px;
		block-size: 24px;
		fill: none;
		stroke: currentColor;
		stroke-width: 2;
	}
	.name {
		max-inline-size: 100%;
		overflow: hidden;
		font-size: var(--text-sm);
		line-height: 1.3;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	.note {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		block-size: 64px;
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	.note p {
		margin: 0;
	}
	button {
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
</style>
