<script lang="ts">
	import { pieces } from '#lib/mod/reveal.ts';

	// Text somebody else wrote, shown as text and nothing more: never markup, never a link. A hidden
	// character (a bidirectional control, a zero width character) is taken out and shown as a marker
	// with its code point. The text sits in bdi, so what it holds reorders nothing around it, and a
	// line feed stays a line break.
	let { text }: { text: string } = $props();
	const parts = $derived(pieces(text));
</script>

<bdi class="inert">
	{#each parts as part, i (i)}{#if 'mark' in part}<span
				class="mark"
				role="img"
				aria-label="hidden character {part.mark}"
			>
				{part.mark}
			</span>{:else}{part.text}{/if}{/each}
</bdi>

<style>
	.inert {
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
	.mark {
		display: inline-block;
		margin-inline: 2px;
		padding: 0 4px;
		border: 1px solid var(--accent);
		border-radius: var(--radius-sm);
		color: var(--accent);
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: 0.75rem;
		line-height: 1.4;
		white-space: nowrap;
		unicode-bidi: isolate;
		direction: ltr;
	}
</style>
