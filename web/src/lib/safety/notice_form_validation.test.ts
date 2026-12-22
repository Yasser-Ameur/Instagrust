import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { ApiFailure } from '#lib/api/client.ts';
import { NoticeControl, receiptLink, validateNotice, type NoticeFields } from './notice.ts';
import { NOTICE_TEXT, SAFETY_TEXT } from './sentences.ts';
import { emailProblem, nameProblem, urlProblem } from './text.ts';

const ok: NoticeFields = {
	url: 'https://example.org/p/123',
	category: 'illegal_hate',
	explanation: 'It calls for violence against a group.',
	name: '',
	email: '',
	goodFaith: true
};

const TOKEN = 'A'.repeat(43);

describe('the notice body', () => {
	it('is exactly what the server reads, with empty optional fields as null', () => {
		const { body, errors } = validateNotice(ok);
		expect(errors).toEqual({});
		expect(body).toEqual({
			target_url: 'https://example.org/p/123',
			category: 'illegal_hate',
			explanation: 'It calls for violence against a group.',
			reporter_name: null,
			reporter_email: null,
			good_faith: true
		});
	});

	it('carries a name and an email when given, and trims the address of the content', () => {
		const { body } = validateNotice({
			...ok,
			url: '  https://example.org/u/ada \n',
			name: 'Ada',
			email: 'ada@example.org'
		});
		expect(body).toMatchObject({
			target_url: 'https://example.org/u/ada',
			reporter_name: 'Ada',
			reporter_email: 'ada@example.org'
		});
	});

	it('sends nothing while any field is wrong, naming each one', () => {
		const { body, errors } = validateNotice({
			url: '',
			category: '',
			explanation: '  ',
			name: ' ',
			email: 'nope',
			goodFaith: false
		});
		expect(body).toBeNull();
		expect(Object.keys(errors).sort()).toEqual(
			['category', 'email', 'explanation', 'goodFaith', 'name', 'url'].sort()
		);
		expect(errors.goodFaith).toBe(NOTICE_TEXT.goodFaithRequired);
		expect(errors.category).toBe(NOTICE_TEXT.chooseReason);
	});
});

describe('the address of the content', () => {
	it.each([
		['', SAFETY_TEXT.urlRequired],
		['   ', SAFETY_TEXT.urlRequired],
		['example.org/p/1', SAFETY_TEXT.urlInvalid],
		['ftp://example.org/x', SAFETY_TEXT.urlInvalid],
		['javascript:alert(1)', SAFETY_TEXT.urlInvalid],
		['https://', SAFETY_TEXT.urlInvalid],
		['https://example.org/\u0007', SAFETY_TEXT.urlInvalid],
		['https://example.org/‮', SAFETY_TEXT.urlInvalid],
		['https://ada:secret@example.org/', SAFETY_TEXT.urlCredentials],
		['https://ada@example.org/', SAFETY_TEXT.urlCredentials]
	])('refuses %j', (text, sentence) => {
		expect(urlProblem(text)).toBe(sentence);
	});

	it('accepts http and https with a path, a query and a port', () => {
		for (const u of [
			'http://example.org',
			'https://example.org:8443/p/1?x=1#y',
			'https://[2001:db8::1]/u/ada'
		])
			expect(urlProblem(u), u).toBeNull();
	});

	it('holds at most 2,048 characters', () => {
		const long = 'https://example.org/' + 'a'.repeat(2048 - 'https://example.org/'.length);
		expect(urlProblem(long)).toBeNull();
		expect(urlProblem(long + 'a')).toBe('Use at most 2,048 characters; this has 2,049.');
	});
});

describe('the explanation of a notice', () => {
	const run = (explanation: string) => validateNotice({ ...ok, explanation }).errors.explanation;

	it('is required, so DSA Article 16 gets its explanation', () => {
		expect(run('')).toBe(SAFETY_TEXT.explanationRequired);
		expect(run(' \n\t ')).toBe(SAFETY_TEXT.explanationRequired);
		expect(run('x')).toBeUndefined();
	});

	it('holds at most 5,000 characters and the characters the server accepts', () => {
		expect(run('a'.repeat(5000))).toBeUndefined();
		expect(run('a'.repeat(5001))).toBe('Use at most 5,000 characters; this has 5,001.');
		expect(run('a\u0000b')).toBe('Character 2 cannot be sent. Remove it.');
		expect(run('ab⁧c')).toBe('Character 3 cannot be sent. Remove it.');
		expect(run('two\nlines\tand a tab')).toBeUndefined();
	});
});

describe('the name and the email', () => {
	it('take an empty value as none and refuse white space alone', () => {
		expect(nameProblem('')).toBeNull();
		expect(nameProblem('   ')).toBe(SAFETY_TEXT.nameBlank);
		expect(emailProblem('')).toBeNull();
	});

	it('hold a name of 1 to 200 characters with no control character at all', () => {
		expect(nameProblem('a'.repeat(200))).toBeNull();
		expect(nameProblem('a'.repeat(201))).toBe('Use at most 200 characters; this has 201.');
		expect(nameProblem('Ada\nLovelace')).toBe('Character 4 cannot be sent. Remove it.');
		expect(nameProblem('Ada‏L')).toBe('Character 4 cannot be sent. Remove it.');
	});

	it('read an email as the server does: one @ between two parts, no white space', () => {
		for (const good of ['a@b', 'ada@example.org', 'a.b+c@d.e.f'])
			expect(emailProblem(good), good).toBeNull();
		for (const bad of ['ada', '@b', 'a@', 'a@@b', 'a@b@c', 'a b@c', 'a@b\tc', 'a@b\u0000'])
			expect(emailProblem(bad), JSON.stringify(bad)).toBe(SAFETY_TEXT.emailInvalid);
		expect(emailProblem('a'.repeat(249) + '@b.cd')).toBeNull();
		expect(emailProblem('a'.repeat(250) + '@b.cd')).toBe(
			'Use at most 254 characters; this has 255.'
		);
	});
});

describe('sending a notice', () => {
	const receipt = { id: '812', status_url: `https://snd.example.org/notices/812#${TOKEN}` };

	function control(now = () => 0) {
		const sent: unknown[] = [];
		const answers: { resolve: (r: typeof receipt) => void; reject: (e: unknown) => void }[] = [];
		const c = new NoticeControl(
			(body) => {
				sent.push(body);
				return new Promise((resolve, reject) => answers.push({ resolve, reject }));
			},
			vi.fn(),
			now
		);
		Object.assign(c.fields, ok);
		return { c, sent, answers };
	}

	it('sends one request however often it is tapped, and ends on the receipt link', async () => {
		const { c, sent, answers } = control();
		const done = c.submit();
		void c.submit();
		expect(sent).toHaveLength(1);
		answers[0].resolve(receipt);
		await done;
		expect(c.phase).toBe('sent');
		expect(c.link).toBe(receipt.status_url);
	});

	it('sends nothing while a field is wrong', async () => {
		const { c, sent } = control();
		c.fields.url = 'nope';
		await c.submit();
		expect(sent).toEqual([]);
		expect(c.errors.url).toBe(SAFETY_TEXT.urlInvalid);
		expect(c.summary).toBe(NOTICE_TEXT.fix);
	});

	it('422 says the notice was not accepted and keeps every field', async () => {
		const { c, answers } = control();
		const done = c.submit();
		answers[0].reject(new ApiFailure('validation_failed', 422, 'x'));
		await done;
		expect(c.error).toBe(NOTICE_TEXT.rejected);
		expect(c.fields).toEqual(ok);
		expect(c.phase).toBe('editing');
	});

	it('429 says the wait, keeps every field and holds the button for it', async () => {
		let now = 5_000;
		const { c, answers } = control(() => now);
		const done = c.submit();
		answers[0].reject(new ApiFailure('rate_limited', 429, 'x', 120));
		await done;
		expect(c.error).toBe('Too many attempts. Try again in 2 minutes.');
		expect(c.fields).toEqual(ok);
		expect(c.waiting()).toBe(true);
		now += 120_000;
		expect(c.waiting()).toBe(false);
	});

	it('an outage keeps the fields and says so', async () => {
		const { c, answers } = control();
		const done = c.submit();
		answers[0].reject(new ApiFailure('unavailable', 0, 'x'));
		await done;
		expect(c.error).toBe('The server could not be reached. Check your connection and try again.');
		expect(c.fields).toEqual(ok);
	});
});

describe('the receipt link', () => {
	it('is the status URL the server gave, when it names the notice and carries its token', () => {
		expect(receiptLink({ id: '9', status_url: `https://a.example/notices/9#${TOKEN}` })).toBe(
			`https://a.example/notices/9#${TOKEN}`
		);
	});

	it.each([
		['no token', 'https://a.example/notices/9'],
		['a short token', 'https://a.example/notices/9#abc'],
		['a token in a query', `https://a.example/notices/9?token=${TOKEN}`],
		['another notice', `https://a.example/notices/10#${TOKEN}`],
		['another scheme', `ftp://a.example/notices/9#${TOKEN}`],
		['not a URL', 'nope']
	])('is none for %s', (_name, status_url) => {
		expect(receiptLink({ id: '9', status_url })).toBeNull();
	});
});

describe('the form', async () => {
	const { default: Page } = await import('../../routes/report/+page.svelte');
	const html = render(Page, { props: {} }).body;

	it('labels every field and says it needs no account', () => {
		for (const label of [
			NOTICE_TEXT.address,
			NOTICE_TEXT.category,
			NOTICE_TEXT.explanation,
			NOTICE_TEXT.name,
			NOTICE_TEXT.email
		])
			expect(html, label).toContain(label);
		expect(html).toContain(NOTICE_TEXT.lead);
		expect(html).toMatch(/<h1[^>]*>Report illegal content<\/h1>/);
		expect(html).toMatch(/role="alert"/);
		expect(html).toMatch(/<button[^>]*type="submit"[^>]*>Send notice<\/button>/);
		expect(html).toContain('type="checkbox"');
	});

	it('asks for the right keyboards and never forces capitals on an address or email', () => {
		expect(html).toMatch(/inputmode="url"/);
		expect(html).toMatch(/type="email"/);
		expect(html).toMatch(/autocomplete="email"/);
		expect(html).toMatch(/autocapitalize="none"/);
	});
});
