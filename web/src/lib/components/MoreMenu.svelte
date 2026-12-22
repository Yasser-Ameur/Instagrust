<script lang="ts">
	import { TERMS_FEED_HREF } from '#lib/feed/modes.ts';
	import NavIcon from './NavIcon.svelte';

	// The sidebar's More entry: a disclosure at its foot with the places that are not a tab: the
	// settings screens, how the feeds work and signing out. It closes on Escape, on a press outside
	// it and when a link is followed, and Escape gives focus back to the button.
	const LINKS = [
		{ href: '/settings/profile', label: 'Edit profile' },
		{ href: '/settings/privacy', label: 'Privacy' },
		{ href: '/settings/security', label: 'Security' },
		{ href: '/settings/devices', label: 'Devices' },
		{ href: TERMS_FEED_HREF, label: 'How feeds work' },
		{ href: '/logout', label: 'Sign out' }
	];

	let open = $state(false);
	let root: HTMLElement | undefined = $state();
	let button: HTMLButtonElement | undefined = $state();
	const uid = $props.id();

	function onkeydown(event: KeyboardEvent): void {
		if (open && event.key === 'Escape') {
			open = false;
			button?.focus();
		}
	}

	function onpointerdown(event: PointerEvent): void {
		if (open && root && !root.contains(event.target as Node)) open = false;
	}
</script>

<svelte:window {onkeydown} {onpointerdown} />

<div class="more" bind:this={root}>
	<button
		bind:this={button}
		type="button"
		class="entry"
		aria-expanded={open}
		aria-controls="{uid}-list"
		onclick={() => (open = !open)}
	>
		<NavIcon name="more" filled={open} />
		<span class="label">More</span>
	</button>
	<ul id="{uid}-list" class="pop" hidden={!open}>
		<!-- eslint-disable svelte/no-navigation-without-resolve -- fixed paths of the app, which has no base path -->
		{#each LINKS as link (link.href)}
			<li><a href={link.href} onclick={() => (open = false)}>{link.label}</a></li>
		{/each}
		<!-- eslint-enable svelte/no-navigation-without-resolve -->
	</ul>
</div>

<style>
	.more {
		position: relative;
	}
	.entry {
		display: flex;
		align-items: center;
		gap: var(--space-4);
		inline-size: 100%;
		min-block-size: 48px;
		padding: 0 var(--space-3);
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--text);
		font: inherit;
		font-size: var(--text-base);
		cursor: pointer;
	}
	.label {
		min-inline-size: 0;
	}
	.pop {
		position: absolute;
		inset-inline-start: var(--space-2);
		inset-block-end: calc(100% + var(--space-1));
		z-index: 8;
		inline-size: 232px;
		margin: 0;
		padding: var(--space-2);
		list-style: none;
		background: var(--surface);
		border: 1px solid var(--hairline);
		border-radius: var(--radius);
		box-shadow: 0 4px 24px rgb(0 0 0 / 0.18);
	}
	.pop[hidden] {
		display: none;
	}
	.pop a {
		display: flex;
		align-items: center;
		min-block-size: var(--touch);
		padding: 0 var(--space-3);
		border-radius: var(--radius-sm);
		color: var(--text);
		font-size: var(--text-chrome);
		text-decoration: none;
	}
	@media (hover: hover) {
		.entry:hover,
		.pop a:hover {
			background: var(--placeholder);
		}
	}
	/* The sidebar of 72 px shows the icon alone; the name stays for assistive technology. */
	@media (max-width: 1023.98px) {
		.label {
			position: absolute;
			inline-size: 1px;
			block-size: 1px;
			overflow: hidden;
			clip-path: inset(50%);
			white-space: nowrap;
		}
		.entry {
			justify-content: center;
			padding: 0;
		}
	}
	@media (prefers-reduced-motion: no-preference) {
		.pop:not([hidden]) {
			animation: pop var(--dur-sheet) var(--ease);
			transform-origin: bottom left;
		}
		@keyframes pop {
			from {
				opacity: 0;
				transform: scale(0.97);
			}
		}
	}
</style>
