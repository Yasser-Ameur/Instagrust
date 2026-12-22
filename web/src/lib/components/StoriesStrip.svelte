<script lang="ts">
	import type { StoryTrayEntry, UserBrief } from '#lib/api/types.ts';
	import { isSeen, markSeen, readSeen, type Seen } from '#lib/feed/seen_stories.ts';
	import Avatar from './Avatar.svelte';

	// The row of stories above the feed: the viewer's own tile first, then the followed users with a
	// story. A ring of the accent and amber says a story is new, a grey one that it was opened on
	// this device, and the words say it as well. The row scrolls sideways inside itself, snaps to
	// its tiles and never widens the page.
	type Props = { entries: StoryTrayEntry[]; viewer: UserBrief | null; seen?: Seen };

	let { entries, viewer, seen: seenIn }: Props = $props();

	// The prop only seeds the first value: the row changes it as stories are opened.
	// svelte-ignore state_referenced_locally
	let seen: Seen = $state.raw(seenIn ?? readSeen());
	const own = $derived(viewer ? (entries.find((e) => e.user.id === viewer.id) ?? null) : null);
	const others = $derived(entries.filter((e) => e.user.id !== viewer?.id));
	const number = new Intl.NumberFormat('en-US');

	// A tile focused by the keyboard is brought wholly into the row: the browser leaves one that is
	// partly in view where it is, with its ring cut off at the edge of the screen.
	const reveal = (e: FocusEvent) =>
		(e.currentTarget as HTMLElement).scrollIntoView({ block: 'nearest', inline: 'nearest' });
	const open = (e: StoryTrayEntry) => (seen = markSeen(seen, e.user.id, e.latest_story_at));
	const ringOf = (e: StoryTrayEntry) =>
		isSeen(seen, e.user.id, e.latest_story_at) ? 'seen' : 'new';
</script>

<section class="strip" aria-labelledby="strip-title">
	<h2 id="strip-title" class="visually-hidden">Stories</h2>
	<!-- eslint-disable svelte/no-navigation-without-resolve -- the paths are fixed or built from a user id the server sent, and the app has no base path -->
	<ul>
		{#if viewer}
			<li>
				{#if own}
					<a
						class="cell"
						href="/stories/{encodeURIComponent(own.user.id)}"
						onclick={() => open(own)}
						onfocus={reveal}
					>
						<span class="ring {ringOf(own)}">
							<span class="gap"><Avatar user={viewer} size={66} /></span>
						</span>
						<span class="name">Your story</span>
						<span class="visually-hidden">, {ringOf(own)}</span>
					</a>
				{:else}
					<a class="cell" href="/new/capture?kind=story" onfocus={reveal}>
						<span class="ring none">
							<span class="gap"><Avatar user={viewer} size={66} /></span>
							<span class="plus" aria-hidden="true">
								<svg viewBox="0 0 24 24"><path d="M12 7v10M7 12h10" /></svg>
							</span>
						</span>
						<span class="name">Your story</span>
						<span class="visually-hidden">, add a story</span>
					</a>
				{/if}
			</li>
		{/if}
		{#each others as entry (entry.user.id)}
			<li>
				<a
					class="cell"
					href="/stories/{encodeURIComponent(entry.user.id)}"
					onclick={() => open(entry)}
					onfocus={reveal}
				>
					<span class="ring {ringOf(entry)}">
						<span class="gap"><Avatar user={entry.user} size={66} /></span>
					</span>
					<span class="name"><bdi>{entry.user.username}</bdi></span>
					<span class="visually-hidden">
						, {number.format(entry.story_count)}
						{entry.story_count === 1 ? 'story' : 'stories'}, {ringOf(entry)}
					</span>
				</a>
			</li>
		{/each}
	</ul>
	<!-- eslint-enable svelte/no-navigation-without-resolve -->
</section>

<style>
	.strip {
		contain: inline-size;
		min-inline-size: 0;
	}
	/* Positioned, so the visually hidden words stay inside the scrolling row. */
	ul {
		position: relative;
		display: flex;
		gap: var(--space-1);
		margin: 0;
		padding: var(--space-3) var(--gutter);
		overflow-x: auto;
		overscroll-behavior-x: contain;
		scroll-snap-type: x proximity;
		scroll-padding-inline: var(--gutter);
		list-style: none;
		scrollbar-width: none;
		/* The tiles fade out at the edges to say the row goes on. */
		mask-image: linear-gradient(
			to right,
			transparent 0,
			#000 var(--gutter),
			#000 calc(100% - 24px),
			transparent 100%
		);
	}
	ul::-webkit-scrollbar {
		display: none;
	}
	li {
		flex: none;
		scroll-snap-align: start;
	}
	.cell {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-1);
		inline-size: 80px;
		min-block-size: var(--touch);
		color: var(--text);
		text-decoration: none;
		border-radius: var(--radius-sm);
	}
	.ring {
		position: relative;
		display: grid;
		padding: 2px;
		border-radius: 50%;
	}
	.ring.new {
		background: linear-gradient(45deg, var(--ring-from), var(--ring-to));
	}
	.ring.seen {
		background: var(--ring-seen);
	}
	.ring.none {
		background: none;
	}
	/* A gap of the page's own colour between the ring and the picture. */
	.gap {
		display: grid;
		padding: 2px;
		border-radius: 50%;
		background: var(--bg);
	}
	.plus {
		position: absolute;
		inset-block-end: 2px;
		inset-inline-end: 2px;
		display: grid;
		place-items: center;
		inline-size: 22px;
		block-size: 22px;
		border-radius: 50%;
		background: var(--accent);
		color: var(--on-accent);
		box-shadow: 0 0 0 2px var(--bg);
	}
	.plus svg {
		inline-size: 14px;
		block-size: 14px;
		fill: none;
		stroke: currentColor;
		stroke-width: 2.5;
		stroke-linecap: round;
	}
	.name {
		max-inline-size: 100%;
		overflow: hidden;
		font-size: var(--text-meta);
		line-height: 1.3;
		white-space: nowrap;
		text-overflow: ellipsis;
	}
	@media (prefers-reduced-motion: no-preference) {
		.ring {
			transition: transform var(--dur-press) var(--ease);
		}
		.cell:active .ring {
			transform: scale(0.95);
		}
	}
</style>
