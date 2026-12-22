<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { me } from '#lib/auth/session.svelte.ts';
	import { backupNotice } from '#lib/chat/backup_notice.svelte.ts';

	const notice = $derived(backupNotice(me.value?.user.id ?? null));
	// The backup settings page says the same thing in its own words, once: no second banner there.
	const here = $derived(page.url.pathname.startsWith(resolve('/(app)/settings/backup')));
</script>

{#if notice && !here}
	<aside class="backup-notice" aria-labelledby="backup-notice-title">
		<p id="backup-notice-title" class="title">Backup needs you</p>
		<p class="text">{notice.text}</p>
		<a href={resolve('/(app)/settings/backup')}>Open backup settings</a>
	</aside>
{/if}

<style>
	.backup-notice {
		margin: var(--space-3) var(--gutter);
		padding: var(--space-3) var(--space-4);
		border: 2px solid var(--accent);
		border-radius: var(--radius-sm);
		background: var(--surface);
		overflow-wrap: anywhere;
	}
	.title {
		margin: 0;
		font-weight: 700;
	}
	.text {
		margin: var(--space-2) 0;
	}
	a {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: var(--touch);
		min-inline-size: var(--touch);
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--bg);
		color: var(--text);
		font-weight: 600;
		text-decoration: none;
	}
</style>
