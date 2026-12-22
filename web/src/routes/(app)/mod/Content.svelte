<script lang="ts">
	import type { CommentView, PostView, UserBrief } from '#lib/api/types.ts';
	import type { ModInstant, ModReport, NoteTarget } from '#lib/mod/api.ts';
	import type { PhotoHold } from '#lib/mod/instant_photo.svelte.ts';
	import { MOD_TEXT, TARGET_WORDS } from '#lib/mod/sentences.ts';
	import Inert from './Inert.svelte';
	import Media from './Media.svelte';
	import MessageText from './MessageText.svelte';

	// The reported content, as inert text. Names sit in bdi, every text shows its hidden characters,
	// nothing is a link and no file loads before the moderator asks. The reporter is not here: the
	// server never sends one.
	type Props = {
		report: ModReport;
		target: PostView | CommentView | NoteTarget | UserBrief | ModInstant | null;
		// The photo of a reported Instant, held for as long as the report is open.
		photo?: PhotoHold | null;
		// The content is known to be gone (the server said so).
		missing?: boolean;
	};
	let { report, target, missing = false, photo = null }: Props = $props();

	const post = $derived(report.target_type === 'post' && target ? (target as PostView) : null);
	const comment = $derived(
		report.target_type === 'comment' && target ? (target as CommentView) : null
	);
	const account = $derived(report.target_type === 'user' && target ? (target as UserBrief) : null);
	const note = $derived(report.target_type === 'note' && target ? (target as NoteTarget) : null);
	const instant = $derived(
		report.target_type === 'instant' && target ? (target as ModInstant) : null
	);
	const sentWhen = (iso: string): string => {
		const t = Date.parse(iso);
		return Number.isNaN(t) ? '' : new Date(t).toLocaleString();
	};
	const name = (u: UserBrief): string => u.display_name.trim() || u.username;
</script>

<section aria-labelledby="content-title" class="content">
	<h2 id="content-title">{MOD_TEXT.content}: {TARGET_WORDS[report.target_type] ?? ''}</h2>
	{#if report.message}
		<MessageText message={report.message} />
	{:else if missing || (!post && !comment && !note && !account && !instant && report.target_type !== 'unknown')}
		<p class="note">{MOD_TEXT.targetMissing}</p>
	{/if}
	{#if post}
		<dl>
			<dt>{MOD_TEXT.author}</dt>
			<dd>
				<Inert text={name(post.author)} />
				<span class="handle"><Inert text={post.author.username} /></span>
			</dd>
			<dt>{MOD_TEXT.state}</dt>
			<dd>{post.state}</dd>
			<dt>{MOD_TEXT.caption}</dt>
			<dd>
				{#if post.caption === ''}{MOD_TEXT.noText}{:else}<Inert text={post.caption} />{/if}
			</dd>
		</dl>
		<Media media={post.media} />
	{:else if comment}
		<dl>
			<dt>{MOD_TEXT.author}</dt>
			<dd>
				<Inert text={name(comment.author)} />
				<span class="handle"><Inert text={comment.author.username} /></span>
			</dd>
			<dt>{MOD_TEXT.comment}</dt>
			<dd>
				{#if comment.body === ''}{MOD_TEXT.noText}{:else}<Inert text={comment.body} />{/if}
			</dd>
		</dl>
	{:else if note}
		<dl>
			<dt>{MOD_TEXT.note}</dt>
			<dd><Inert text={note.text} /></dd>
			{#if !note.live}
				<dt>{MOD_TEXT.state}</dt>
				<dd>{MOD_TEXT.noteGone}</dd>
			{/if}
		</dl>
	{:else if instant}
		<dl>
			<dt>{MOD_TEXT.author}</dt>
			<dd>
				{#if instant.author}
					<Inert text={name(instant.author)} />
					<span class="handle"><Inert text={instant.author.username} /></span>
				{:else}
					{MOD_TEXT.noText}
				{/if}
			</dd>
			<dt>{MOD_TEXT.state}</dt>
			<dd>{MOD_TEXT.instantStates[instant.state] ?? instant.state}</dd>
			<dt>{MOD_TEXT.sentAt}</dt>
			<dd><time datetime={instant.created_at}>{sentWhen(instant.created_at)}</time></dd>
			<dt>{MOD_TEXT.caption}</dt>
			<dd>
				{#if instant.caption === ''}{MOD_TEXT.noText}{:else}<Inert text={instant.caption} />{/if}
			</dd>
			<dt>{MOD_TEXT.reporterOpened}</dt>
			<dd>
				{#if instant.reporters_opened.length === 0}
					{MOD_TEXT.reporterNotOpened}
				{:else}
					{#each instant.reporters_opened as o (o.opened_at)}
						<time datetime={o.opened_at}>{sentWhen(o.opened_at)}</time>
					{/each}
				{/if}
			</dd>
		</dl>
		{#if instant.held}<p class="note">{MOD_TEXT.heldNote}</p>{/if}
		{#if photo}
			<div class="photo" style:aspect-ratio={`${instant.width || 4} / ${instant.height || 3}`}>
				{#if photo.url}
					<img src={photo.url} alt="" width={instant.width} height={instant.height} />
				{:else}
					<span class="idle">{photo.has ? MOD_TEXT.photoHidden : MOD_TEXT.noPhoto}</span>
				{/if}
			</div>
			{#if photo.has}
				<button
					type="button"
					aria-pressed={photo.url !== ''}
					onclick={() => (photo.url ? photo.hide() : photo.show())}
				>
					{photo.url ? MOD_TEXT.hidePhoto : MOD_TEXT.showPhoto}
				</button>
			{/if}
		{/if}
	{:else if account}
		<dl>
			<dt>{MOD_TEXT.account}</dt>
			<dd>
				<Inert text={name(account)} />
				<span class="handle"><Inert text={account.username} /></span>
			</dd>
		</dl>
	{/if}
	<p class="hint">{MOD_TEXT.hiddenNote}</p>
</section>

<style>
	h2 {
		margin: 0 0 var(--space-2);
		font-size: var(--text-lg);
	}
	dl {
		display: grid;
		gap: var(--space-1) 0;
		margin: 0 0 var(--space-2);
	}
	dt {
		margin-block-start: var(--space-2);
		color: var(--text-muted);
		font-size: var(--text-sm);
		font-weight: 600;
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	.handle {
		color: var(--text-muted);
	}
	.photo {
		display: grid;
		place-items: center;
		max-inline-size: 100%;
		margin-block: var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		overflow: hidden;
	}
	.photo img {
		inline-size: 100%;
		block-size: 100%;
		object-fit: contain;
	}
	.idle {
		padding: var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
	button {
		min-block-size: var(--touch);
		min-inline-size: 7rem;
		padding: 0 var(--space-4);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--surface);
		color: var(--text);
		font: inherit;
		font-weight: 600;
		cursor: pointer;
	}
	.note,
	.hint {
		margin: 0 0 var(--space-3);
		color: var(--text-muted);
		font-size: var(--text-sm);
	}
</style>
