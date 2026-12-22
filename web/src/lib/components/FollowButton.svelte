<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { retryWait } from '#lib/auth/errors.ts';
	import { FollowControl, followApi, followLabel, type FollowState } from '#lib/feed/follow.ts';
	import { feedMessage } from '#lib/feed/messages.ts';

	// Follows or unfollows one user (DESIGN 4.4.3). The control shows a click's outcome at once and
	// rolls back when the server refuses it; onchange reports each shown state, for the counts.
	// The button is a toggle: aria-pressed says whether the user follows (or asked to), and the
	// accessible name is the visible word and the username ("Following ada"), so the name always
	// starts with what the button shows (WCAG 2.5.3). Without `optimistic` (a private account) it
	// shows only what the server confirmed and ignores clicks while a request runs.
	type Props = {
		userId: string;
		username: string;
		initial: FollowState;
		optimistic?: boolean;
		onchange?: (state: FollowState) => void;
		// Plain accent text, as in the right column.
		compact?: boolean;
	};

	let {
		userId,
		username,
		initial,
		optimistic = true,
		onchange = () => {},
		compact = false
	}: Props = $props();

	// The control starts from the first props: a new user gets a new button (keyed by id).
	const start = untrack(() => ({ userId, initial, optimistic }));
	let shown: FollowState = $state(start.initial);
	let busy = $state(false);
	let error = $state('');

	const control = new FollowControl(
		start.userId,
		start.initial,
		followApi,
		() => {
			if (control.shown !== shown) onchange(control.shown);
			shown = control.shown;
			busy = control.busy;
			error = control.error
				? (retryWait(control.error)?.words ?? feedMessage('follow', control.error))
				: '';
		},
		Date.now,
		start.optimistic
	);

	let alive = true;
	onDestroy(() => (alive = false));

	function toggle() {
		if (alive) control.toggle();
	}

	const uid = $props.id();
</script>

<span class="follow">
	<button
		class="follow-button"
		class:compact
		class:active={shown !== 'none'}
		type="button"
		aria-label="{followLabel(shown)} {username}"
		aria-pressed={shown !== 'none'}
		aria-describedby={error ? `${uid}-error` : undefined}
		aria-busy={busy ? 'true' : undefined}
		onclick={toggle}
	>
		{followLabel(shown)}
	</button>
	{#if error}
		<span class="follow-error" id="{uid}-error" role="alert">{error}</span>
	{/if}
</span>

<style>
	.follow {
		display: inline-flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-1);
		min-inline-size: 0;
	}
	/* 36 px to the eye; the pseudo element carries the hit area to the 44 px touch size. */
	.follow-button {
		position: relative;
		min-block-size: 36px;
		min-inline-size: 6.5rem;
		padding: 0 var(--space-4);
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--accent);
		color: var(--on-accent);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	.follow-button::after {
		content: '';
		position: absolute;
		inset: -4px 0;
	}
	/* The right column's Follow: 12 px accent text, a 44 px hit area, no fill. */
	.follow-button.compact,
	.follow-button.compact.active {
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-2);
		background: none;
		color: var(--accent);
		font-size: 0.75rem;
	}
	.follow-button.compact.active {
		color: var(--text-muted);
	}
	.follow-button.compact::after {
		inset: 0;
	}
	.follow-button.active {
		background: var(--placeholder);
		color: var(--text);
	}
	@media (hover: hover) {
		.follow-button.active:hover {
			background: var(--hairline);
		}
	}
	.follow-error {
		color: var(--accent);
		font-size: var(--text-sm);
		font-weight: 600;
		overflow-wrap: anywhere;
	}
</style>
