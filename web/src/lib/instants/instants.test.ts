// The Instants screens: the sentences that must stay honest, the caption rules, the camera
// sentences without an offer to choose a file, and the pages as first rendered.
import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import InstantsPage from '../../routes/(app)/instants/+page.svelte';
import ArchivePage from '../../routes/(app)/instants/archive/+page.svelte';
import SendPage from '../../routes/(app)/instants/send/+page.svelte';
import ViewPage from '../../routes/(app)/instants/[id]/+page.svelte';
import { captionLength, captionProblem } from './caption.ts';
import { photoUrl } from './client.ts';
import { cameraSentence } from './camera_words.ts';
import { asksForQuote, quoted } from './quote.ts';
import {
	NOT_ENCRYPTED,
	REACTIONS,
	SCREENSHOT,
	WORDS,
	agePhrase,
	reactionOf,
	waitPhrase
} from './words.ts';

vi.mock('$app/state', () => ({ page: { params: { id: '7' }, url: new URL('http://x/') } }));

function strings(value: unknown, out: string[] = []): string[] {
	if (typeof value === 'string') out.push(value);
	else if (typeof value === 'function') {
		for (const arg of [0, 1, 2, 30]) {
			try {
				const r = (value as (n: never) => unknown)(arg as never);
				if (typeof r === 'string') out.push(r);
			} catch {
				/* a function that takes text */
			}
		}
		out.push((value as (a: string, b: string) => string)('Ana', '5 minutes ago'));
	} else if (value && typeof value === 'object')
		Object.values(value).forEach((v) => strings(v, out));
	return out;
}

describe('the words', () => {
	it('say the screenshot sentence exactly and never claim a block', () => {
		expect(SCREENSHOT).toBe('People who open this can still capture their screen.');
		expect(NOT_ENCRYPTED).toBe(
			'Instants and reactions to them are not end to end encrypted. The server stores them in a form it can read. Your mutual followers can each open this once within 24 hours.'
		);
		for (const s of strings(WORDS))
			expect(s).not.toMatch(/screenshot[s]? (is|are) (blocked|prevented)/i);
	});

	it('use no dash as punctuation', () => {
		for (const s of [...strings(WORDS), SCREENSHOT, NOT_ENCRYPTED])
			expect(s).not.toMatch(/—|–| - /);
	});

	it('offer six reactions', () => {
		expect(REACTIONS.map((r) => r.id)).toEqual([
			'heart',
			'laugh',
			'wow',
			'sad',
			'fire',
			'thumbs_up'
		]);
	});

	it('cut the offer to choose a file from every camera sentence', () => {
		for (const p of ['unsupported', 'denied', 'missing', 'busy', 'stopped', 'failed'] as const) {
			expect(cameraSentence(p)).not.toMatch(/file/i);
			expect(cameraSentence(p).endsWith('.')).toBe(true);
		}
		expect(cameraSentence('denied')).toBe(
			'Camera access was refused. Allow it in the browser settings for this site.'
		);
	});

	it('phrase waits and ages', () => {
		expect(waitPhrase(7500)).toBe('2 hours 5 minutes');
		expect(waitPhrase(40)).toBe('40 seconds');
		expect(agePhrase('2026-01-01T00:00:00Z', Date.parse('2026-01-01T02:10:00Z'))).toBe(
			'2 hours ago'
		);
		expect(WORDS.rateLimited(null)).toBe('You can send at most 30 Instants in 24 hours.');
	});
});

describe('the caption', () => {
	it('counts what a person counts', () => {
		expect(captionLength('é')).toBe(1);
		expect(captionLength('\u{1F468}‍\u{1F469}‍\u{1F467}')).toBe(1);
		expect(captionLength('\u{1F1EB}\u{1F1F7}')).toBe(1);
	});
	it('allows 100 and refuses 101 characters, controls and direction overrides', () => {
		expect(captionProblem('x'.repeat(100))).toBeNull();
		expect(captionProblem('x'.repeat(101))).toBe(WORDS.captionTooLong);
		expect(captionProblem('a\nb')).toBe(WORDS.captionBad);
		expect(captionProblem('a‮b')).toBe(WORDS.captionBad);
		expect(captionProblem('')).toBeNull();
	});
});

describe('a reply', () => {
	it('puts the quoted line before the message, with no image', () => {
		expect(quoted('hello')).toBe('Replied to your instant\nhello');
		expect(asksForQuote(new URLSearchParams('quote=instant'))).toBe(true);
		expect(asksForQuote(new URLSearchParams('quote=x'))).toBe(false);
	});
});

describe('the photo of an open', () => {
	it('lives in one object URL', () => {
		const made = vi.fn(() => 'blob:x');
		vi.stubGlobal('URL', { createObjectURL: made, revokeObjectURL: vi.fn() });
		expect(
			photoUrl({
				id: '1',
				caption: '',
				content_type: 'image/jpeg',
				width: 1,
				height: 1,
				data: 'AAAA'
			})
		).toBe('blob:x');
		expect(made).toHaveBeenCalledTimes(1);
		vi.unstubAllGlobals();
	});
});

describe('the pages as first rendered', () => {
	it('the Instants screen offers sending and the archive, with the help text', () => {
		const html = render(InstantsPage, { props: {} }).body;
		expect(html).toContain('Send an Instant');
		expect(html).toContain('Your instants');
		expect(html).toContain(SCREENSHOT);
	});

	it('the send screen says both honest sentences before anything is sent, and takes no file', () => {
		const html = render(SendPage, { props: {} }).body;
		expect(html).toContain(NOT_ENCRYPTED);
		expect(html).toContain(SCREENSHOT);
		expect(html).not.toContain('type="file"');
		expect(html).not.toContain('<video');
	});

	it('the viewer never opens by arriving and shows no photo', () => {
		const html = render(ViewPage, { props: {} }).body;
		expect(html).not.toContain('<img');
		expect(html).not.toContain('blob:');
	});
});

describe('the entry count and the archive', () => {
	it('says how many are unopened, or that there are none', () => {
		expect(WORDS.unopened(1)).toBe('1 unopened Instant');
		expect(WORDS.unopened(4)).toBe('4 unopened Instants');
		expect(WORDS.entryEmpty).toBe('No new Instants.');
	});

	it('says who opened an archived Instant and what it is now', () => {
		expect(WORDS.archiveOpened(1)).toBe('Opened by 1 person');
		expect(WORDS.archiveOpened(3)).toBe('Opened by 3 people');
		expect(WORDS.archiveNotOpened).toBe('Not opened yet');
		expect(WORDS.reactions(2)).toBe('2 reactions');
		expect(Object.keys(WORDS.states)).toEqual(['sent', 'expired', 'unsent']);
		expect(reactionOf('fire')?.name).toBe('Fire');
		expect(reactionOf(null)).toBeNull();
	});

	it('says how long the archive keeps what was sent', () => {
		expect(WORDS.retention(1, 60)).toContain('for 1 day,');
		expect(WORDS.retention(365, 60)).toContain('for 365 days,');
	});

	it('the archive page as first rendered says nothing of a photo', () => {
		const html = render(ArchivePage, { props: {} }).body;
		expect(html).not.toContain('<img');
	});
});

describe('what the sentences promise', () => {
	it('tell the reader the sender sees the open, its time and the reaction', async () => {
		const { WORDS } = await import('./words.ts');
		expect(WORDS.openWarning).toContain(
			'The sender sees that you opened it, when, and your reaction.'
		);
	});

	it('say Instants and reactions are not end to end encrypted, and the camera only', async () => {
		const { NOT_ENCRYPTED, CAMERA_ONLY } = await import('./words.ts');
		expect(NOT_ENCRYPTED).toMatch(/Instants and reactions to them are not end to end encrypted/);
		expect(CAMERA_ONLY).toBe('The app sends only a photo its camera takes now.');
	});

	it('says when the photo leaves the server, and that a reported one is kept, with the figure from the server', async () => {
		const { WORDS } = await import('./words.ts');
		const keeps = 'except that a photo someone reported is kept for moderators for up to';
		const after = 'after it was reported.';
		expect(WORDS.deleteConfirm(60)).toBe(
			`Delete this Instant? The photo leaves the server within two hours, ${keeps} 60 days ${after}`
		);
		expect(WORDS.deleteConfirm(1)).toContain(`${keeps} 1 day ${after}`);
		expect(WORDS.retention(30, 90)).toBe(
			`Your sent Instants stay in Your instants for 30 days, then they are deleted. The photo leaves the server within two hours, ${keeps} 90 days ${after}`
		);
	});

	it('types no figure for the report exception when the server has not said it', async () => {
		const { WORDS } = await import('./words.ts');
		const sentence = WORDS.deleteConfirm(null);
		expect(sentence).toContain(
			'a photo someone reported is kept for moderators for a limited time after it was reported.'
		);
		expect(sentence).not.toMatch(/[0-9]/);
	});

	it('makes no claim of a stored address or of an address with a lifetime', async () => {
		const mod = await import('./words.ts');
		const all = JSON.stringify([mod.WORDS, mod.NOT_ENCRYPTED, mod.CAMERA_ONLY]);
		expect(all).not.toMatch(/cache|address|URL|link to the photo/i);
		expect(all).not.toMatch(/ [-\u2013\u2014] /);
	});
});
