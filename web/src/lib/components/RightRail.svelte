<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api/client.ts';
	import type { Page, UserBrief } from '#lib/api/types.ts';
	import { me } from '#lib/auth/session.svelte.ts';
	import UserRow from '#lib/feed/UserRow.svelte';
	import { profileHref } from '#lib/feed/links.ts';
	import { footerLinks } from '#lib/footer-links.ts';
	import Avatar from './Avatar.svelte';

	// The column to the right of the feed from 1160 px: the viewer's own account, then the most
	// followed public accounts they do not follow yet (GET /suggestions/popular-users, the one list
	// of people the server offers; it is the same for everyone, so it is not called "suggested for
	// you"), Nothing is asked before the column shows.
	const WIDE = '(min-width: 1160px)';

	let people: UserBrief[] = $state.raw([]);
	let shown = $state(false);

	const self = $derived(me.value?.user ?? null);
	const href = $derived(self ? profileHref(self.username) : null);
	// The second line only when the display name says something the username does not.
	const aka = $derived(
		self && self.display_name.trim() !== '' && self.display_name.trim() !== self.username
			? self.display_name.trim()
			: ''
	);

	async function load(owner: string): Promise<void> {
		try {
			const [popular, following] = await Promise.all([
				api<UserBrief[]>('GET', '/suggestions/popular-users'),
				api<Page<UserBrief>>('GET', `/users/${encodeURIComponent(owner)}/following`)
			]);
			const known = new Set(
				(Array.isArray(following?.items) ? following.items : []).map((u) => u.id)
			);
			people = (Array.isArray(popular) ? popular : [])
				.filter((u) => u.id !== owner && !known.has(u.id))
				.slice(0, 5);
		} catch {
			people = [];
		}
	}

	onMount(() => {
		const query = matchMedia(WIDE);
		const sync = () => {
			shown = query.matches;
		};
		sync();
		query.addEventListener('change', sync);
		return () => query.removeEventListener('change', sync);
	});

	// Asked once, when the column first shows and the viewer is known.
	let asked = false;
	$effect(() => {
		if (shown && self && !asked) {
			asked = true;
			void load(self.id);
		}
	});
</script>

<aside class="rail" aria-label="Your account and accounts to follow">
	{#if self}
		<div class="own">
			{#if href}
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- built by profileHref from a checked username -->
				<a class="who" {href}>
					<Avatar user={self} size={44} />
					<span class="names">
						<span class="username"><bdi>{self.username}</bdi></span>
						{#if aka}<span class="display"><bdi>{aka}</bdi></span>{/if}
					</span>
				</a>
			{:else}
				<span class="who">
					<Avatar user={self} size={44} />
					<span class="names"><span class="username"><bdi>{self.username}</bdi></span></span>
				</span>
			{/if}
		</div>
	{/if}

	{#if people.length > 0}
		<section aria-labelledby="rail-people">
			<h2 id="rail-people">Most followed</h2>
			<ul class="people">
				{#each people as user (user.id)}
					<UserRow {user} follow compact />
				{/each}
			</ul>
		</section>
	{/if}
	<!-- Small muted links close the column. -->
	<nav class="legal" aria-label="Legal">
		<ul>
			{#each footerLinks as link (link.href)}
				<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- footer-links.ts holds plain app paths and the app has no base path -->
				<li><a href={link.href}>{link.label}</a></li>
			{/each}
		</ul>
		<p>{__PRODUCT_NAME__}</p>
	</nav>
</aside>

<style>
	.rail {
		display: none;
	}
	@media (min-width: 1160px) {
		.rail {
			display: block;
			position: sticky;
			inset-block-start: 0;
			align-self: flex-start;
			flex: none;
			inline-size: 320px;
			padding-block: var(--space-5);
		}
	}
	.who {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-block-size: var(--touch);
		color: var(--text);
		text-decoration: none;
	}
	.names {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
		line-height: var(--leading-chrome);
	}
	.username {
		font-size: var(--text-chrome);
		font-weight: 600;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.display {
		color: var(--text-muted);
		font-size: var(--text-chrome);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	section {
		margin-block-start: var(--space-4);
	}
	h2 {
		margin: 0 0 var(--space-2);
		color: var(--text-muted);
		font-size: 0.875rem;
		font-weight: 600;
		line-height: var(--leading-chrome);
	}
	.legal {
		margin-block-start: var(--space-6);
		color: var(--text-muted);
		font-size: 0.75rem;
	}
	.legal ul {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1) var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.legal a {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		justify-content: center;
		color: inherit;
	}
	.legal p {
		margin: 0;
	}
	.people {
		margin: 0 calc(-1 * var(--gutter));
		padding: 0;
		list-style: none;
	}
</style>
