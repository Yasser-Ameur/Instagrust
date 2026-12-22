<script lang="ts">
	import type { Meta } from '#lib/api/types.ts';
	import { duration, rankConfigured, stage2On } from '#lib/legal/tokens.ts';

	// The legal basis of each purpose, written from what the software does (DESIGN 6.2). Regulation
	// (EU) 2016/679 is the GDPR; Regulation (EU) 2022/2065 is the Digital Services Act. The software
	// sends no push notification and no email, so there is no row for consent. A row with `open` rests
	// on a question the software cannot settle, and says so.
	const OPEN = 'The operator must confirm this with a lawyer.';

	// The answer of GET /meta: it says whether learned ranking is configured, whether a model orders
	// the feeds now, and for how many days the files made from the records are kept.
	let { meta }: { meta?: Meta | null } = $props();

	type Row = {
		purpose: string;
		what: string;
		// A link to the page that says more, shown after what the row covers.
		more?: { text: string; href: string };
		basis: string;
		why: string;
		open?: string;
	};
	const rows: Row[] = $derived([
		{
			purpose: 'Your account and the service',
			what: 'Creating your account and signing you in, showing your profile, posts, notes and instants to the people you chose, delivering your chats, building your feed in Newest first and Popular, making your data export.',
			basis: 'Article 6(1)(b): the contract you enter when you accept the terms.',
			why: 'Needed to provide the service you asked for.',
			open: `Whether a contract with someone under 18 holds depends on the law of the operator's country. ${OPEN}`
		},
		{
			purpose: 'Security, abuse prevention, rate limiting and audit records',
			what: 'Session records, the hourly limit on how fast one address can ask for things, the log of sign ins and account changes, encrypted off site copies, and the service logs.',
			basis: 'Article 6(1)(f): legitimate interests.',
			why: 'The interest of the operator and of everyone who uses the service in keeping accounts from being taken over, stopping abuse, tracing changes to an account and recovering after a failure.'
		},
		{
			purpose: 'Reports, moderation, statements of reasons and notices',
			what: 'Reports, moderators’ decisions, the statements of reasons sent to the person concerned, notices sent through the report form, and evidence held for the authorities.',
			basis:
				'Article 6(1)(c) where Regulation (EU) 2022/2065 requires it: Article 16 (notice and action) and Article 17 (statement of reasons). Article 6(1)(f) for the rest.',
			why: 'A legal duty of the operator where that regulation applies. Otherwise the interest in keeping the service free of what breaks the terms and in answering the reports people send.'
		},
		{
			purpose: 'The ranked feed',
			what:
				rankConfigured(meta) && typeof meta?.rank_records_days === 'number'
					? `While your feed is on Ranked, the posts shown to you and what you do with them, kept for the time the retention section gives, ${stage2On(meta) ? 'to order your feed and Reels with models trained on them' : 'to train the models of this instance'}. The model files, the profile made from the posts you watched and the training files made from the records are kept at most ${duration(meta.rank_records_days)}.`
					: 'While your feed is on Ranked, the posts shown to you and what you do with them, kept for the time the retention section gives, to train later versions of the ranking.',
			more: { text: 'The terms list what is recorded.', href: '/legal/terms#feed-modes' },
			basis: 'Article 6(1)(f): legitimate interests.',
			why: 'The interest in ordering the feed usefully. Where this instance offers it, Ranked is the default for adults. Switching your feed to Newest first and your Reels to Popular stops the records about you.',
			open: `Whether this interest outweighs yours, for records tied to an account, is an open question. ${OPEN}`
		},
		{
			purpose: 'Your age',
			what: 'The date you turn 18, worked out from the birth month and year you give at sign up. It is kept only until within a day after that date; an adult keeps only the fact that they are one.',
			basis: 'Article 6(1)(f): legitimate interests.',
			why: 'The interest in protecting people under 18: their accounts start private and are not offered Ranked.'
		}
	]);
</script>

<table class="bases">
	<caption> Why the service may use your data, under Regulation (EU) 2016/679 (the GDPR) </caption>
	<thead>
		<tr>
			<th scope="col">Purpose</th>
			<th scope="col">What it covers</th>
			<th scope="col">Legal basis</th>
			<th scope="col">The duty or the interest</th>
		</tr>
	</thead>
	<tbody>
		{#each rows as row (row.purpose)}
			<tr>
				<th scope="row">{row.purpose}</th>
				<td data-label="What it covers">
					{row.what}
					{#if row.more}
						<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- a path of this site, which has no base path -->
						<a href={row.more.href}>{row.more.text}</a>
					{/if}
				</td>
				<td data-label="Legal basis">{row.basis}</td>
				<td data-label="The duty or the interest">
					{row.why}
					{#if row.open}
						<strong class="open">{row.open}</strong>
					{/if}
				</td>
			</tr>
		{/each}
	</tbody>
</table>
<p class="bases-note">
	The operator of this instance is the controller of your data. This table ships with the software
	and is a starting point: the operator must review it against their own situation and country, and
	is responsible for it being right.
</p>

<style>
	.bases {
		inline-size: 100%;
		border-collapse: collapse;
		font-size: var(--text-sm);
		line-height: 1.45;
	}
	caption {
		padding-block-end: var(--space-2);
		font-weight: 700;
		text-align: start;
	}
	th,
	td {
		padding: var(--space-2);
		border: 1px solid var(--border);
		text-align: start;
		vertical-align: top;
	}
	.open {
		display: block;
		margin-block-start: var(--space-2);
	}
	thead th {
		background: var(--surface, transparent);
	}
	@media (max-width: 40rem) {
		thead {
			position: absolute;
			clip-path: inset(50%);
			block-size: 1px;
			inline-size: 1px;
			overflow: hidden;
		}
		tr,
		th,
		td {
			display: block;
		}
		tr {
			margin-block-end: var(--space-3);
		}
		td {
			border-block-start: 0;
		}
		/* The header row is hidden on a narrow screen, so each cell names its column. */
		td::before {
			content: attr(data-label);
			display: block;
			color: var(--text-muted);
			font-size: var(--text-sm);
			font-weight: 700;
		}
	}
</style>
