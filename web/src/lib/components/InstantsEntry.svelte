<script lang="ts">
	import { onMount } from 'svelte';
	import { resolve } from '$app/paths';
	import { ApiFailure } from '#lib/api/client.ts';
	import { loadHidden, loadTray, type Tile } from '#lib/instants/client.ts';
	import { WORDS } from '#lib/instants/words.ts';

	// The way into Instants, above the chat list: up to three blank tiles stacked in a corner, the
	// word Instants and the count of unopened ones. The tiles are blank by design: an unopened
	// Instant shows nothing of its photo, not even a blurred copy. Nothing shows when the reader
	// hid Instants, or when the entry cannot be read, which the Instants screen then explains.
	let tiles: Tile[] = $state.raw([]);
	let shown = $state(false);

	onMount(() => {
		void (async () => {
			try {
				const [setting, tray] = await Promise.all([loadHidden(), loadTray()]);
				tiles = tray;
				shown = !setting.hidden;
			} catch (e) {
				// A server that does not answer or an old one without Instants: the entry stays away.
				if (!(e instanceof ApiFailure)) throw e;
				shown = e.code !== 'not_found';
			}
		})();
	});

	const count = $derived(tiles.length);
</script>

{#if shown}
	<a class="entry" href={resolve('/(app)/instants')}>
		<span class="stack" aria-hidden="true">
			{#each tiles.slice(0, 3) as tile, i (tile.id)}
				<span class="tile" style:--i={i}></span>
			{:else}
				<span class="tile quiet"></span>
			{/each}
		</span>
		<span class="label">
			<strong>{WORDS.entry}</strong>
			<span class="sub">{count > 0 ? WORDS.unopened(count) : WORDS.entryEmpty}</span>
		</span>
	</a>
{/if}

<style>
	/* A row of the inbox: round blank tiles that overlap, the word and the count, a hairline under. */
	.entry {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: 72px;
		padding: var(--space-2) var(--gutter);
		border-block-end: 1px solid var(--hairline);
		color: var(--text);
		text-decoration: none;
	}
	.entry:focus-visible {
		outline: 2px solid var(--focus);
		outline-offset: -2px;
	}
	.stack {
		position: relative;
		flex: none;
		inline-size: 72px;
		block-size: 56px;
	}
	.tile {
		position: absolute;
		inset-block-start: 0;
		inset-inline-start: calc(var(--i) * 12px);
		inline-size: 56px;
		block-size: 56px;
		border: 2px solid var(--bg);
		border-radius: 50%;
		background: var(--placeholder);
		box-shadow: 0 0 0 2px var(--accent);
	}
	.tile:nth-child(2) {
		box-shadow: none;
	}
	.tile:nth-child(3) {
		box-shadow: none;
	}
	.tile.quiet {
		box-shadow: none;
	}
	.label {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
	}
	.sub {
		color: var(--text-muted);
		font-size: var(--text-chrome);
	}
</style>
