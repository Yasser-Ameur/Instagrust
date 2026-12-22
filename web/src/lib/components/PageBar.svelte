<script lang="ts">
	import type { Snippet } from 'svelte';
	import BackButton from './BackButton.svelte';

	// The bar of a screen that has its own: 48 px on a phone, a hairline under it, a back chevron or
	// nothing at the start, the title in the middle (or at the start) and what the screen needs at
	// the end. It takes the place of the shell's logo bar, which the shell hides on these routes
	// (page_bar.ts). `phoneOnly` leaves it out from 768 px, where the sidebar is the way back and the
	// page has its own heading. The title is the page's h1 when `heading` is set.
	type Props = {
		title: string;
		// The screen's logical parent: back goes in history when the previous entry is in the app,
		// here otherwise. Omit it for a bar with no back control.
		back?: string;
		heading?: boolean;
		align?: 'center' | 'start';
		phoneOnly?: boolean;
		// The title's id (a page names its region by it) and whether script may focus it.
		titleId?: string;
		focusable?: boolean;
		titleEl?: HTMLElement;
		start?: Snippet;
		end?: Snippet;
	};

	let {
		title,
		back,
		heading = false,
		align = 'center',
		phoneOnly = false,
		titleId,
		focusable = false,
		titleEl = $bindable(),
		start,
		end
	}: Props = $props();
</script>

<div class="page-bar" class:phone-only={phoneOnly} class:at-start={align === 'start'}>
	<div class="side lead">
		{#if start}
			{@render start()}
		{:else if back !== undefined}
			<BackButton parent={back} />
		{/if}
	</div>
	<svelte:element
		this={heading ? 'h1' : 'p'}
		class="title"
		id={titleId}
		tabindex={focusable ? -1 : undefined}
		bind:this={titleEl}
	>
		{title}
	</svelte:element>
	<div class="side tail">
		{#if end}{@render end()}{/if}
	</div>
</div>

<style>
	.page-bar {
		position: sticky;
		inset-block-start: 0;
		z-index: 4;
		display: grid;
		grid-template-columns: minmax(var(--touch), 1fr) auto minmax(var(--touch), 1fr);
		align-items: center;
		min-block-size: calc(var(--topbar) + env(safe-area-inset-top));
		padding-block-start: env(safe-area-inset-top);
		padding-inline: max(var(--space-1), env(safe-area-inset-left))
			max(var(--space-1), env(safe-area-inset-right));
		background: var(--bg);
		box-shadow: 0 1px 0 var(--hairline);
	}
	.at-start {
		grid-template-columns: auto 1fr auto;
	}
	.side {
		display: flex;
		align-items: center;
		min-inline-size: 0;
	}
	.tail {
		justify-content: flex-end;
	}
	.title {
		min-inline-size: 0;
		margin: 0;
		overflow: hidden;
		font-size: 1rem;
		font-weight: 700;
		line-height: 1.25;
		text-align: center;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.title:focus {
		outline: none;
	}
	.at-start .title {
		padding-inline: var(--space-2);
		font-size: var(--text-lg);
		text-align: start;
	}
	.page-bar :global(.bar-button) {
		display: inline-grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		background: none;
		color: var(--text);
		font: inherit;
		cursor: pointer;
	}
	/* From 768 px the bar is a row of the page, not a bar: nothing sticks, no line under it. */
	@media (min-width: 768px) {
		.page-bar {
			position: static;
			min-block-size: var(--touch);
			padding-block-start: 0;
			padding-inline: 0;
			box-shadow: none;
			grid-template-columns: auto 1fr auto;
		}
		.title {
			padding-inline: var(--space-2);
			font-size: var(--text-lg);
			text-align: start;
		}
		.phone-only {
			display: none;
		}
	}
</style>
