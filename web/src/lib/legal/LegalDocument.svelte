<script lang="ts">
	import type { Meta } from '#lib/api/types.ts';
	import { keepFor, parseMarkdown, type Block, type Inline } from '#lib/legal/markdown.ts';
	import LegalBases from '#lib/legal/LegalBases.svelte';
	import NotAffiliated from '#lib/legal/NotAffiliated.svelte';
	import OperatorDetails from '#lib/legal/OperatorDetails.svelte';
	import {
		SLOTS,
		fillTokens,
		haveFigures,
		rankConfigured,
		stage2On,
		tokensIn
	} from '#lib/legal/tokens.ts';

	// One legal page: the text of a file, shown through the small safe reader in markdown.ts, so the
	// file becomes plain data and Svelte's own elements, never markup.
	//
	// Two things come from the server and not from the file. Who runs this instance is a block
	// (`{{operator}}`, `{{legal-bases}}` and `{{not-affiliated}}` in a paragraph of their own). Every
	// span of time and every age is a token inside a sentence (`{{deletion_grace_days}}`), filled from
	// GET /meta. A page that holds such a token is not shown until the server's figures are known,
	// because a figure typed into the page could be wrong for this instance. undefined: /meta has not
	// answered yet. null: it did not.
	type Props = { source: string | undefined; meta: Meta | null | undefined };
	let { source, meta }: Props = $props();

	// A paragraph or a list item may be for one state of the instance (learned ranking never configured,
	// ordering the feeds, or configured with no model in use);
	// only the text for this instance is read at all, so a figure in the other case is never asked for.
	const blocks = $derived(
		source
			? keepFor(parseMarkdown(source), {
					stage2: stage2On(meta),
					configured: rankConfigured(meta)
				})
			: []
	);
	const needsFigures = $derived(source ? tokensIn(source).length > 0 : false);
	const ready = $derived(!needsFigures || haveFigures(meta));
	const shown = $derived(ready ? blocks : blocks.slice(0, blocks.findIndex(isHeading) + 1));

	function isHeading(block: Block): boolean {
		return block.type === 'heading';
	}

	function slotOf(block: Block): string | null {
		if (block.type !== 'p' || block.inline.length !== 1) return null;
		const only = block.inline[0];
		if (only.type !== 'text') return null;
		const name = /^\{\{([a-z-]+)\}\}$/.exec(only.text.trim())?.[1];
		return name && SLOTS.includes(name) ? name : null;
	}

	function filled(text: string): string {
		return ready && haveFigures(meta) ? fillTokens(text, meta) : text;
	}

	export function plain(node: Inline): string {
		return node.type === 'text' ? filled(node.text) : node.children.map(plain).join('');
	}

	const title = $derived(
		blocks
			.find((b) => b.type === 'heading')
			?.inline.map(plain)
			.join('') ?? 'Legal'
	);
</script>

<svelte:head>
	<title>{source ? title : 'Not found'} · {__PRODUCT_NAME__}</title>
</svelte:head>

{#snippet inline(nodes: Inline[])}
	{#each nodes as node, i (i)}
		{#if node.type === 'text'}
			{filled(node.text)}
		{:else if node.type === 'strong'}
			<strong>{@render inline(node.children)}</strong>
		{:else if node.type === 'em'}
			<em>{@render inline(node.children)}</em>
		{:else if node.href.startsWith('/')}
			<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a path of this site, which has no base path -->
			<a href={node.href}>{@render inline(node.children)}</a>
		{:else}
			<a href={node.href} rel="external noopener noreferrer">{@render inline(node.children)}</a>
		{/if}
	{/each}
{/snippet}

<article class="legal">
	{#if source}
		{#each shown as block, i (i)}
			{#if block.type === 'heading'}
				<svelte:element this={`h${block.level}`} id={block.id ?? undefined}>
					{@render inline(block.inline)}
				</svelte:element>
			{:else if block.type === 'p'}
				{@const slot = slotOf(block)}
				{#if slot === 'operator'}
					<OperatorDetails {meta} />
				{:else if slot === 'legal-bases'}
					<LegalBases {meta} />
				{:else if slot === 'not-affiliated'}
					<NotAffiliated />
				{:else}
					<p>{@render inline(block.inline)}</p>
				{/if}
			{:else if block.type === 'ul'}
				<ul>
					{#each block.items as item, j (j)}<li>{@render inline(item)}</li>{/each}
				</ul>
			{:else}
				<ol>
					{#each block.items as item, j (j)}<li>{@render inline(item)}</li>{/each}
				</ol>
			{/if}
		{/each}
		{#if !ready}
			{#if meta === undefined}
				<p role="status">Loading this page.</p>
			{:else}
				<p role="status">
					This page needs the server to show its figures. Reload when you are online.
				</p>
			{/if}
		{/if}
	{:else}
		<h1>Not found</h1>
		<p>This page does not exist.</p>
	{/if}
</article>

<style>
	.legal {
		max-inline-size: 42rem;
		margin-inline: auto;
		padding: var(--space-5) var(--gutter);
		overflow-wrap: anywhere;
	}
	h1 {
		margin: 0 0 var(--space-3);
		font-size: var(--text-xl);
	}
	h2 {
		margin: var(--space-5) 0 var(--space-2);
		font-size: var(--text-lg);
		scroll-margin-block-start: var(--space-4);
	}
	h3 {
		margin: var(--space-4) 0 var(--space-2);
		font-size: var(--text-base);
	}
	p,
	ul,
	ol {
		margin: 0 0 var(--space-3);
		line-height: 1.55;
	}
	li + li {
		margin-block-start: var(--space-1);
	}
	a {
		display: inline-block;
		min-block-size: var(--touch);
		line-height: var(--touch);
	}
</style>
