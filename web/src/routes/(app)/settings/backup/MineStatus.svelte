<script lang="ts">
	// What this page says about the backup this device keeps: the alerts the state calls for, each
	// once, and the date of the last backup the current recovery kit can open (only for a copy that
	// was checked and is ours).
	import type { BackupState } from '#lib/chat/backup.ts';
	import { BACKUP_TEXT as T } from './words.ts';

	let { backup }: { backup: Extract<BackupState, { kind: 'mine' }> } = $props();

	const when = (at: number): string => new Date(at).toLocaleString();
	const size = (bytes: number): string =>
		bytes < 1024 * 1024
			? `${Math.max(1, Math.round(bytes / 1024))} KB`
			: `${(bytes / 1048576).toFixed(1)} MB`;
	const last = $derived(
		backup.openableAt !== null
			? when(backup.openableAt)
			: backup.unknown || backup.legacy || backup.unverified
				? T.lastUnknown
				: backup.replaced || backup.missing || backup.unregistered || backup.olderCopy
					? T.lastGone
					: T.lastNone
	);
</script>

{#if backup.unknown}<p class="auth-alert" role="alert">{T.unknownKit}</p>{/if}
{#if backup.unregistered}<p class="auth-alert" role="alert">{T.unregistered}</p>{/if}
{#if backup.missing}<p class="auth-alert" role="alert">{T.missing}</p>{/if}
{#if backup.replaced}<p class="auth-alert" role="alert">{T.replaced}</p>{/if}
{#if backup.olderCopy}<p class="auth-alert" role="alert">{T.olderCopy}</p>{/if}
{#if backup.unverified}<p class="auth-alert" role="alert">{T.unverified}</p>{/if}
<dl>
	<dt>{T.last}</dt>
	<dd>{last}</dd>
	{#if !backup.missing && !backup.unregistered}
		<dt>{T.size}</dt>
		<dd>{size(backup.byteSize)}</dd>
	{/if}
</dl>

<style>
	dl {
		display: grid;
		grid-template-columns: minmax(0, max-content) minmax(0, 1fr);
		gap: var(--space-1) var(--space-3);
		margin: 0 0 var(--space-4);
	}
	dt {
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	/* A narrow screen stacks the label over its value: side by side, a long label takes the row and
	   leaves the value one character wide. */
	@media (max-width: 30rem) {
		dl {
			grid-template-columns: minmax(0, 1fr);
			gap: 0;
		}
		dd {
			margin-bottom: var(--space-3);
		}
	}
	.auth-alert:empty {
		display: none;
	}
</style>
