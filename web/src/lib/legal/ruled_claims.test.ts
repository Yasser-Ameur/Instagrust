import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import { legalMeta } from '../../../test/fixtures/legal_meta.ts';
import { DELETE_WORDS, graceLead, graceWaitTitle } from '../account/words.ts';
import LegalDocument from './LegalDocument.svelte';
import { FIXED_FIGURES } from './tokens.ts';

// Sentences of the notice and the terms that say something the code either does or does not do,
// each held against the code. The text is read as a person reads it: no markup, one space between
// words.

const content = (name: string) =>
	readFileSync(new URL(`../../content/legal/${name}.md`, import.meta.url), 'utf8');
const repo = (path: string) =>
	readFileSync(new URL(`../../../../${path}`, import.meta.url), 'utf8');

const shown = (name: string) =>
	render(LegalDocument, { props: { source: content(name), meta: legalMeta() } })
		.body.replace(/<!--.*?-->/g, '')
		.replace(/<[^>]+>/g, ' ')
		.replace(/\s+/g, ' ');
const privacy = shown('privacy');
const terms = shown('terms');

describe('posts and comments', () => {
	// A route that changes a post or a comment: a PATCH or a PUT on the post or comment itself.
	const routes = repo('crates/sn-social/src/routes.rs');
	const editRoute = routes
		.split('.route(')
		.slice(1)
		.some((chunk) => {
			const path = /^\s*"([^"]+)"/.exec(chunk)?.[1] ?? '';
			return /^\/(?:posts|comments)\/\{[a-z_]+\}$/.test(path) && /\b(?:patch|put)\(/.test(chunk);
		});

	it('are not said to be editable while no route edits them', () => {
		const claim =
			/\b(?:posts?|comments?)\b[^.]*\b(?:can be|may be|are|is) (?:edited|changed)\b|\bedit (?:your |a |the )?(?:posts?|comments?)\b/i;
		if (!editRoute) expect(privacy).not.toMatch(claim);
	});

	it('are said not to be editable, and what to do instead', () => {
		if (editRoute) return;
		expect(privacy).toContain(
			'Your posts and comments cannot be edited. You can delete them where you made them and post them again, or write to the privacy contact above to have one corrected.'
		);
	});
});

describe('where Ranked is offered', () => {
	it('is the default for adults only where this instance offers it', () => {
		expect(privacy).toContain('Where this instance offers Ranked, it is on by default for adults.');
		expect(privacy).not.toContain('Ranked is on by default for adults');
		expect(terms).toContain('Ranked is the default for adults, where this instance offers it.');
	});
});

describe('timing words that the code makes exact', () => {
	it('keeps the date you turn 18 until within a day after that date, not until that day', () => {
		expect(privacy).toContain('until within a day after that date');
		expect(privacy).not.toContain('until that day');
	});

	it('says the stored answer is served when the server cannot be reached, not only offline', () => {
		expect(privacy).not.toMatch(/when you are offline|Without a connection/);
		expect(privacy.match(/when the server cannot be reached/gi)).toHaveLength(2);
	});

	it('says about for the off site backups wherever a span of them is given', () => {
		const spans = [...content('privacy').matchAll(/(\w+) \{\{backup_days\}\}/g)].map((m) => m[1]);
		expect(spans.length).toBeGreaterThan(1);
		expect(spans.filter((word) => word !== 'about')).toEqual([]);
	});

	it('names a revoked device as kept while a chat backup or a history transfer names it', () => {
		expect(privacy).toContain(
			'or later while a chat backup it wrote still exists or a history transfer names it'
		);
	});

	it('drops "up to" from the wait before an account is erased, which is exact', () => {
		expect(graceLead(5)).toContain('after a wait of 5 days.');
		expect(graceLead(5)).not.toContain('up to');
		expect(graceWaitTitle(5)).toBe('During the wait of 5 days');
	});

	it('pins the story span to the constant that shows a story', () => {
		const story = FIXED_FIGURES.story_hours;
		expect(story.source).toBe('crates/sn-social/src/write.rs');
		expect(repo(story.source)).toMatch(story.pattern);
		expect(repo(story.source)).toMatch(/const STORY_HOURS: &str = "24 hours";/);
	});
});

describe('what the service keeps of chats and storage', () => {
	it('says how long a membership, its changes and the read positions stay', () => {
		expect(privacy).toContain(
			'Erasing your account deletes your membership of every chat, and the chat itself when nobody who asked or accepted is left in it.'
		);
		expect(privacy).toMatch(
			/How far each device has read: until the device is removed from the chat or deleted/
		);
	});

	it('says how long the storage counts and the upload fingerprints stay', () => {
		expect(privacy).toContain(
			'The counts stay until your account is erased, and the fingerprints stay with the record of each file until then at the latest.'
		);
	});
});

describe('consent', () => {
	it('is said to be no basis, and the table lists none', () => {
		expect(privacy).toContain(
			'Nothing here rests on your consent, so there is no consent to withdraw.'
		);
		expect(repo('web/src/lib/legal/LegalBases.svelte')).not.toMatch(/6\(1\)\(a\)/);
	});
});

describe('words of the deletion screen', () => {
	it('calls the kept reports records of decisions, which is what they are', () => {
		const kept = DELETE_WORDS.kept.items.join(' ');
		expect(kept).toContain('because they are records of decisions');
		expect(kept).not.toContain('legal records');
	});
});
