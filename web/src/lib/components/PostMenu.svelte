<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { PostView } from '#lib/api/types.ts';
	import ConfirmDialog from './ConfirmDialog.svelte';
	import NavIcon from './NavIcon.svelte';
	import ReportButton from './ReportButton.svelte';
	import ShareButton from './ShareButton.svelte';

	// The three dots of a post: Share, then Report on another's post or Delete on the viewer's own.
	// On a phone the choices come up as a sheet from the foot of the screen over a dimmed page; from
	// 768 px as a small menu under the button. Escape, the dimmed area, Cancel and a tap outside the
	// menu close it, and focus goes back to the dots. Delete asks once more before it goes.
	type Props = {
		post: PostView;
		requestId?: string;
		own: boolean;
		ondelete: () => Promise<void>;
	};

	let { post, requestId, own, ondelete }: Props = $props();

	let dialog: HTMLDialogElement | undefined = $state();
	let button: HTMLButtonElement | undefined = $state();
	let root: HTMLElement | undefined = $state();
	let open = $state(false);
	let confirming = $state(false);
	const uid = $props.id();

	function show(): void {
		if (!dialog) return;
		open = true;
		if (matchMedia('(max-width: 767.98px)').matches) dialog.showModal();
		else dialog.show();
	}

	function close(): void {
		dialog?.close();
	}

	function closed(): void {
		open = false;
		button?.focus({ preventScroll: true });
	}

	// A menu that is not modal closes on a press outside it.
	function outside(e: PointerEvent): void {
		if (open && root && !root.contains(e.target as Node)) close();
	}
	$effect(() => {
		if (!open) return;
		document.addEventListener('pointerdown', outside);
		return () => document.removeEventListener('pointerdown', outside);
	});
	onDestroy(() => dialog?.close());

	function ask(): void {
		confirming = true;
	}
</script>

<div class="menu" bind:this={root}>
	<button
		bind:this={button}
		class="dots"
		type="button"
		aria-label="More options"
		aria-haspopup="dialog"
		aria-expanded={open}
		onclick={() => (open ? close() : show())}
	>
		<NavIcon name="dots" />
	</button>
	<dialog
		bind:this={dialog}
		aria-labelledby="{uid}-title"
		onclose={closed}
		onclick={(e) => e.target === dialog && close()}
		onkeydown={(e) => e.key === 'Escape' && close()}
	>
		<div class="sheet">
			<span class="grip" aria-hidden="true"></span>
			<h2 id="{uid}-title" class="visually-hidden">Post options</h2>
			<ul>
				<li><ShareButton postId={post.id} {requestId} label="Share" /></li>
				{#if own}
					<li>
						<button class="item danger" type="button" onclick={ask}>Delete</button>
					</li>
				{:else}
					<li>
						<ReportButton
							target={{ type: 'post', id: post.id }}
							noun="post"
							name="Report this post"
							label="Report"
						/>
					</li>
				{/if}
				<li class="cancel"><button class="item" type="button" onclick={close}>Cancel</button></li>
			</ul>
		</div>
	</dialog>
</div>
{#if confirming}
	<ConfirmDialog
		title="Delete this post?"
		sentence="The post and its comments will be deleted. This cannot be undone."
		action="Delete"
		opener={button}
		onconfirm={() => {
			close();
			void ondelete();
		}}
		onclose={() => (confirming = false)}
	/>
{/if}

<style>
	.menu {
		position: relative;
		flex: none;
	}
	.dots {
		display: inline-grid;
		place-items: center;
		inline-size: var(--touch);
		block-size: var(--touch);
		padding: 0;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--text);
		cursor: pointer;
	}
	dialog {
		padding: 0;
		border: 0;
		color: var(--text);
		background: transparent;
	}
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.sheet :global(.item),
	.sheet :global(.report-button) {
		display: flex;
		align-items: center;
		inline-size: 100%;
		min-block-size: var(--touch);
		padding: 0 var(--space-4);
		border: 0;
		border-radius: 0;
		background: none;
		color: var(--text);
		font: inherit;
		font-size: var(--text-base);
		text-align: start;
		cursor: pointer;
	}
	.sheet :global(.report-button),
	.danger {
		color: var(--like);
		font-weight: 600;
	}
	.grip {
		display: block;
		inline-size: 36px;
		block-size: 4px;
		margin: var(--space-2) auto;
		border-radius: 2px;
		background: var(--border);
	}
	.sheet {
		background: var(--surface);
		color: var(--text);
	}
	/* A phone: a sheet from the foot of the screen, over a dimmed page. */
	@media (max-width: 767.98px) {
		dialog {
			inset: auto 0 0;
			inline-size: 100%;
			max-inline-size: none;
			max-block-size: none;
			margin: 0;
			overflow: visible;
		}
		dialog::backdrop {
			background: var(--scrim);
		}
		.sheet {
			padding-block-end: env(safe-area-inset-bottom);
			border-radius: var(--radius) var(--radius) 0 0;
		}
	}
	@media (max-width: 767.98px) and (prefers-reduced-motion: no-preference) {
		dialog[open] .sheet {
			animation: rise var(--dur-sheet) var(--ease);
		}
		@keyframes rise {
			from {
				transform: translateY(100%);
			}
		}
	}
	/* From 768 px: a small menu under the button, with no Cancel and no grip. */
	@media (min-width: 768px) {
		dialog {
			position: absolute;
			inset: calc(100% + 4px) 0 auto auto;
			z-index: 5;
			margin: 0;
			inline-size: 220px;
		}
		.sheet {
			overflow: hidden;
			border: 1px solid var(--border);
			border-radius: var(--radius);
			box-shadow: 0 4px 16px rgb(0 0 0 / 0.2);
		}
		.grip,
		.cancel {
			display: none;
		}
	}
	@media (hover: hover) {
		.sheet :global(.item):hover,
		.sheet :global(.report-button):hover {
			background: var(--placeholder);
		}
	}
</style>
