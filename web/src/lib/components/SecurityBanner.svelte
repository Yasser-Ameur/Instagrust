<script module lang="ts">
	// The server's count stops at 100, so past 99 it says 99+ (DESIGN 4.4.3).
	export function countWords(count: number): string {
		const n = count > 99 ? '99+' : String(count);
		return `${n} new security ${count === 1 ? 'event' : 'events'} on your account.`;
	}

	// The count is of events newer than this session's previous visit, so the next GET /me reads 0.
	// The banner keeps the count it saw until the user dismisses it or another user signs in.
	const held: { count: number; user: string | null } = $state({ count: 0, user: null });

	export function dismissSecurityBanner(): void {
		held.count = 0;
	}

	function hold(user: string | null, count: number): void {
		if (user !== held.user) {
			held.user = user;
			held.count = 0;
		}
		if (count > 0) held.count = count;
	}
</script>

<script lang="ts">
	import { resolve } from '$app/paths';
	import { me } from '#lib/auth/session.svelte.ts';
	import NavIcon from './NavIcon.svelte';

	const seen = () =>
		hold(me.value?.user.id ?? null, me.value?.security_events_since_last_seen ?? 0);
	seen();
	$effect.pre(seen);

	// The banner names the count only and links the security settings, which list the events: a list
	// fetched here would arrive after the page and push it down.
</script>

{#if held.count > 0}
	<aside class="security-banner" aria-labelledby="security-banner-title">
		<span class="lock" aria-hidden="true"><NavIcon name="lock" size={20} /></span>
		<p class="line">
			<span id="security-banner-title" class="title">{countWords(held.count)}</span>
			<span class="visually-hidden">
				If you do not recognise a change, review your security settings now.
			</span>
		</p>
		<a class="review" href={resolve('/(app)/settings/security')} onclick={dismissSecurityBanner}>
			Review<span class="visually-hidden"> security settings</span>
		</a>
		<button class="close" type="button" onclick={dismissSecurityBanner}>
			<NavIcon name="close" size={20} />
			<span class="visually-hidden">Dismiss</span>
		</button>
	</aside>
{/if}

<style>
	/* One row under the bar: the lock, one line of words, Review and a close. */
	.security-banner {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: 52px;
		padding: 0 var(--space-1) 0 var(--space-3);
		background: var(--placeholder);
		font-size: 0.875rem;
	}
	.lock {
		display: inline-flex;
		flex: none;
	}
	.line {
		flex: 1;
		min-inline-size: 0;
		margin: 0;
		line-height: 1.3;
		overflow-wrap: anywhere;
	}
	.title {
		font-weight: 600;
	}
	.review,
	.close {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-2);
		border: 0;
		background: none;
		font: inherit;
		touch-action: manipulation;
		cursor: pointer;
	}
	.review {
		color: var(--accent);
		font-weight: 700;
		text-decoration: none;
	}
	.close {
		color: var(--text);
	}
</style>
