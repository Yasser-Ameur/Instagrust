import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import { readFileSync } from 'node:fs';
import { FIGURE_TOKENS, FIXED_FIGURES } from './tokens.ts';

vi.mock('#lib/meta.ts', async () => {
	const { legalMeta } = await import('../../../test/fixtures/legal_meta.ts');
	return {
		keptMeta: () => legalMeta(),
		loadMeta: () => Promise.resolve(legalMeta()),
		refreshMeta: () => Promise.resolve(legalMeta())
	};
});

vi.mock('$app/state', () => ({
	page: {
		get params() {
			return { page: 'privacy' };
		},
		url: new URL('http://localhost/legal/privacy')
	}
}));

const { default: Page } = await import('../../routes/legal/[page]/+page.svelte');
const body = render(Page, { props: {} }).body.replace(/<!--.*?-->/g, '');
// What a person reads: no markup, one space between words.
const text = body.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');
const source = readFileSync(new URL('../../content/legal/privacy.md', import.meta.url), 'utf8');

describe('the privacy notice', () => {
	it('has a section for each thing a person needs to know, each with its own id', () => {
		for (const id of [
			'controller',
			'collected',
			'chats',
			'visible',
			'retention',
			'age',
			'rights',
			'after-deletion',
			'cookies',
			'object',
			'automated',
			'export',
			'changes'
		]) {
			expect(body, id).toMatch(new RegExp(`<h2 id="${id}"`));
		}
	});

	it('says what the server sees about chats and that their contents are encrypted', () => {
		expect(body).toContain('encrypted on your device');
		expect(body).toContain('cannot read it');
		expect(body).toContain('not anonymous');
		expect(body).toContain('which device sent each message');
	});

	it('gives the retention figures the server answered, and none it was written with', () => {
		for (const figure of [
			'21 days',
			'5 days',
			'120 days',
			'60 days',
			'14 days',
			'45 days',
			'20 days',
			'2 years',
			'3 years'
		]) {
			expect(text, figure).toContain(figure);
		}
		// A figure the shipped defaults gave and the software does not fix is not in the page, so a page
		// that ignored the server would fail.
		expect(text).not.toContain('180 days');
	});

	it('names the age from the server and where the buttons are', () => {
		expect(text).toContain('at least 15');
		expect(body).toMatch(/<a[^>]*href="\/settings\/export"/);
		expect(body).toMatch(/<a[^>]*href="\/settings\/delete"/);
	});

	it('says what the service keeps of your age', () => {
		expect(text).toContain('keeps only the fact that you are an adult');
		expect(text).toContain('the date you turn 18');
	});

	it('lists the files of the export and what it leaves out', () => {
		for (const file of [
			'account.json',
			'social.json',
			'graph.json',
			'devices.json',
			'chat.json',
			'safety.json',
			'manifest.json'
		]) {
			expect(text, file).toContain(file);
		}
		expect(text).toContain('records of what you were shown and did in Ranked');
		expect(text).not.toContain('within 24 hours');
	});

	it('lists exactly the files the export writes', () => {
		const code = readFileSync(
			new URL('../../../../crates/sn-privacy/src/export.rs', import.meta.url),
			'utf8'
		).replace(/\r\n/g, '\n');
		const written = [...code.matchAll(/\("([a-z]+\.json)",/g)].map((m) => m[1]);
		expect(written.length).toBeGreaterThan(5);
		for (const file of [...written, 'manifest.json']) expect(text, file).toContain(file);
		const named = [...text.matchAll(/\b([a-z]+\.json)\b/g)].map((m) => m[1]);
		for (const file of named) expect([...written, 'manifest.json'], file).toContain(file);
	});

	it('says the application never stores an internet address and what the web server can show', () => {
		expect(text).toContain('The application never stores your internet address');
		expect(text).toContain("web server's error log can show it");
	});

	it('says Ranked is the default for adults and how to stop its records', () => {
		expect(text).toContain('Where this instance offers Ranked, it is on by default for adults');
		expect(text).toContain(
			'your feed to Newest first and your Reels to Popular at any time, which stops those records'
		);
		expect(text).toContain('switching your feed to Newest first and your Reels to Popular.');
	});

	it('links the terms section on feed modes from the notice and from the table', () => {
		const links = [...body.matchAll(/<a href="\/legal\/terms#feed-modes"[^>]*>([^<]*)<\/a>/g)].map(
			(m) => m[1]
		);
		expect(links).toEqual(['The terms list what is recorded.', 'The terms']);
	});

	it('puts the right to object just below the rights list and links it from there', () => {
		const ids = [...body.matchAll(/<h2 id="([a-z-]+)"/g)].map((m) => m[1]);
		expect(ids.indexOf('object')).toBe(ids.indexOf('rights') + 1);
		expect(body).toMatch(
			/<a href="\/legal\/privacy#object"[^>]*>Your right to object<\/a> just below/
		);
	});

	it('names the two decisions the software takes alone and how to ask for a person', () => {
		expect(text).toContain('Two decisions are taken by the software alone.');
		expect(text).toContain('below the minimum age');
		expect(text).toContain('exactly the file of a post that was removed');
		expect(text).toContain('Write to the privacy contact above to have a person look at either.');
	});

	it('says how to get the safeguards for a transfer and who must name a representative', () => {
		expect(text).toContain('the operator names the safeguard used in the block');
		expect(text).toContain('sends you a copy of it on request');
		expect(text).toContain(
			'who offers this service to people in it must in most cases name a representative'
		);
	});

	it('says what the date at the top means and that figures come from the server', () => {
		expect(text).toContain('the date the text of this notice last changed');
		expect(text).toContain('can change a figure without that date changing');
		expect(text).not.toContain('the date at the top changes with it');
	});

	it('says what the backups hold after an erasure, and that a hold is not extended', () => {
		expect(text).toContain('or longer while no newer base backup has been made');
		expect(text).not.toContain('as the authority directs');
	});

	it('says what the export holds of the age, and what it leaves out', () => {
		expect(text).toContain('while you are under 18, the date you turn 18');
		expect(text).toContain('the reports about you or the moderation actions on your account');
		expect(text).toContain('when sign up is by invitation, an invite code');
	});

	it('says what is required to make an account', () => {
		expect(text).toContain('to make an account you must give');
	});

	it('is plain about what the operator must confirm with a lawyer', () => {
		expect(text).toContain('The operator must confirm this with a lawyer.');
		expect(text).not.toMatch(/legal advice\.? (you|we) /i);
	});

	it('says what stays after a deletion', () => {
		for (const phrase of [
			'decisions can be checked, appealed or shown to an authority',
			'security log',
			'cannot be deleted by the server',
			'becomes free'
		]) {
			expect(text, phrase).toContain(phrase);
		}
	});

	it('names the one cookie and says there is no other', () => {
		expect(body).toContain('one cookie, named sid');
		expect(body).toContain('no advertising or analytics cookies');
	});

	// Each sentence below is traced to the code or the design in the notice track's report.
	it('says what a public notice stores and that an account deletion does not reach it', () => {
		expect(body).toContain('public notice');
		expect(body).toContain('email address');
		expect(text).toMatch(/notice[^.]*for 2 years/);
		expect(body).toContain('no account');
	});

	it('names passkeys and the use of an invite code', () => {
		expect(body).toContain('passkey');
		expect(body).toMatch(/credential id/);
		expect(body).toContain('invite code');
	});

	it('lists the browser storage keys the app writes', () => {
		for (const key of [
			'signed-in',
			'ranked-intro-seen',
			'sn-export-',
			'story-spot',
			'player-reloaded',
			'sveltekit:'
		]) {
			expect(body, key).toContain(key);
		}
		expect(body).toContain('closes the tab');
	});

	it('says erased data can stay in off site backups, in the erasure section too', () => {
		const after = body.slice(body.indexOf('id="after-deletion"'), body.indexOf('id="cookies"'));
		expect(after).toContain('off site');
		expect(after).toMatch(/up to \d+ days/);
	});

	it('says what the server sees of a commit in a chat', () => {
		expect(body).toContain('content type');
		expect(body).toContain('epoch');
		expect(body).toContain('adds and removes');
	});

	it('says how often an export can be asked for, including after a restore', () => {
		expect(text).toContain('one export every 24 hours');
		expect(text).toContain('never more than two in 24 hours');
	});

	it('has no placeholder: the operator is shown from /meta at run time', () => {
		expect(body).not.toContain('TODO(owner)');
		expect(source).not.toContain('TODO(owner)');
		expect(body).not.toContain('{{');
		const controller = body.slice(
			body.indexOf('id="controller"'),
			body.indexOf('id="legal-bases"')
		);
		expect(controller).toContain('Operator details');
		expect(controller).toContain('Example Association');
	});

	it('gives the legal basis of each purpose as a table, with the regulation numbers', () => {
		const legal = body.slice(body.indexOf('id="legal-bases"'), body.indexOf('id="collected"'));
		expect(legal).toMatch(/<table/);
		expect(legal).toMatch(/<caption/);
		expect(legal).toMatch(/<th[^>]*scope="col"/);
		for (const text of [
			'Regulation (EU) 2016/679',
			'Regulation (EU) 2022/2065',
			'Article 6(1)(b)',
			'Article 6(1)(f)',
			'Article 6(1)(c)',
			'Article 16',
			'Article 17'
		]) {
			expect(legal, text).toContain(text);
		}
		// What the operator must check, said once and plainly.
		expect(legal).toContain('controller');
		expect(legal).toContain('review');
	});

	it('names the interest behind each legitimate interests row', () => {
		const rows = [...body.matchAll(/<tr[^>]*>([\s\S]*?)<\/tr>/g)].map((m) => m[1]);
		const interests = rows.filter((r) => r.includes('Article 6(1)(f)'));
		expect(interests.length).toBeGreaterThanOrEqual(3);
		for (const row of interests) expect(row).toMatch(/interest/i);
	});

	it('claims no processing the software does not do', () => {
		// The service sends no push notification and no email, so there is no consent row.
		expect(body).not.toContain('Article 6(1)(a)');
		expect(body).not.toMatch(/push notification/i);
	});

	it('lists the rights with where each is used in the app, and the right to complain', () => {
		const rights = body.slice(body.indexOf('id="rights"'), body.indexOf('id="after-deletion"'));
		for (const text of [
			'Article 15',
			'Article 16',
			'Article 17',
			'Article 18',
			'Article 20',
			'Article 21',
			'Article 77'
		]) {
			expect(rights, text).toContain(text);
		}
		expect(rights).toMatch(/<a[^>]*href="\/settings\/profile"/);
		expect(rights).toMatch(/<a[^>]*href="\/settings\/export"/);
		expect(rights).toMatch(/<a[^>]*href="\/settings\/delete"/);
		expect(rights).toContain('or the authority where you live');
		expect(rights).toContain('Article 21: see ');
		expect(rights).toContain('supervisory authority');
	});

	it('keeps logs that name a user number for 30 days at most, and names the setting', () => {
		expect(text).toContain('at most 30 days when the operator uses the settings shipped');
		expect(text).toContain('The operator is responsible for keeping that limit');
		expect(text).not.toContain('The operator decides how long they are kept');
	});

	it('uses no dash as punctuation and invents no company, address or authority', () => {
		expect(source).not.toMatch(/[–—]| - /);
		expect(source).not.toMatch(/\b(GmbH|Ltd|Inc\.|AG|Sarl|LLC)\b/);
		expect(source).not.toMatch(/@[a-z0-9.-]+\.[a-z]{2,}/i);
	});
});

// The Notes section (GDPR Article 13): what a note holds, who sees it, that it is not end to end
// encrypted, why and on what basis, how long, the report copy, the setting, erasure and export. Each
// sentence is written from notes.rs, the migration 0020, the export and the purge; the figures are
// tokens, filled from /meta or from the code that fixes them.
describe('the notes section', () => {
	const section = (() => {
		const at = source.indexOf('## Notes {#notes}');
		return source.slice(at, source.indexOf('\n## ', at + 5));
	})();
	const shown = (() => {
		const at = text.indexOf(' Notes A note is a short text status.');
		return text.slice(at, text.indexOf(' Who can see your data ', at));
	})();

	it('has its own heading id and states each thing Article 13 asks for', () => {
		expect(body).toMatch(/<h2 id="notes"/);
		for (const topic of [
			'What a note holds:',
			'Who sees it:',
			'Not end to end encrypted:',
			'Why and on what basis:',
			'How long:',
			'Reports:',
			'Hide notes:',
			'Erasure and export:'
		]) {
			expect(section, topic).toContain(topic);
		}
	});

	it('says a note is plain text on the server, readable by the operator, and a reply is encrypted', () => {
		expect(shown).toContain('stored on the server as plain text');
		expect(shown).toContain('The operator and the people who run the server can read it');
		expect(shown).toContain('A reply to a note is an ordinary chat message');
		expect(shown).toContain('the server cannot read it');
	});

	it('says who sees it, that likers are the author only, and that no notification is sent', () => {
		expect(shown).toContain('the people who follow you and whom you follow');
		expect(shown).toContain('Only you see how many people liked your note and who they are');
		expect(shown).toContain('A like sends you no notification');
	});

	it('gives the basis, the retention, the report copy, the setting and what erasure and export do', () => {
		expect(shown).toContain('Article 6(1)(b)');
		expect(shown).toContain('stops showing 24 hours after you post it');
		expect(shown).toContain('within an hour after that');
		expect(shown).toContain('the report keeps the text of the note');
		expect(shown).toContain('stay for 2 years');
		expect(shown).toContain('Hide notes');
		expect(shown).toContain('deletes your note and the likes you gave to notes');
		expect(shown).toContain('It does not hold the names of the people who liked your note');
	});

	it('says the erasing of an account usually comes within an hour, later with a backlog', () => {
		expect(source).toContain(
			'The erasing runs once an hour, so it usually comes within an hour after that; a large backlog can take longer.'
		);
	});

	it('types no figure: the 24 hours, the 60 characters and the report days are tokens', () => {
		expect(section).toContain('{{note_hours}}');
		expect(section).toContain('{{note_characters}}');
		expect(section).toContain('{{report_days}}');
		expect(shown).toContain('at most 60 characters');
	});

	it('is named in the legal bases, the retention, the export list and what stays after deletion', () => {
		expect(text).toContain(
			'showing your profile, posts, notes and instants to the people you chose'
		);
		expect(text).toContain('Notes: no longer shown after 24 hours');
		expect(text).toContain('your note and the likes you gave to notes');
		expect(text).toContain('A report of your note keeps the text of the note for 2 years');
	});
});

// The Notes section after the polish read: the purge is "usually within" an hour, a figure the code
// fixes, and the report copy rests on the moderation basis.
describe('the notes section after the polish read', () => {
	const section = (() => {
		const at = source.indexOf('## Notes {#notes}');
		return source.slice(at, source.indexOf('\n## ', at + 5));
	})();

	it('types no hour for the purge: it is a token pinned to the code, and the words say usually', () => {
		expect(section).not.toMatch(/within an hour/);
		expect(section).toContain('usually within {{note_purge}} after that');
		expect(text).toContain('usually within an hour after that');
	});

	it('says the text kept by a report rests on the moderation basis of the table', () => {
		expect(section).toContain(
			'The text a report keeps rests on the basis for reports and moderation in the table above.'
		);
		expect(text).toContain('rests on the basis for reports and moderation in the table above');
	});
});

// The Instants section (GDPR Article 13): what an instant holds, who sees it, that it is not end to
// end encrypted, why and on what basis, how long, what a report keeps, the setting, the copies, and
// erasure and export. Each sentence is written from instants.rs, the migration 0021, sn-safety, the
// export, the purge and deploy/backup; the figures are tokens, filled from /meta or from the code
// that fixes them.
describe('the instants section', () => {
	const section = (() => {
		const at = source.indexOf('## Instants {#instants}');
		return at < 0 ? '' : source.slice(at, source.indexOf('\n## ', at + 5));
	})();
	const shown = (() => {
		const at = text.indexOf(' Instants An instant is a photo');
		return at < 0 ? '' : text.slice(at, text.indexOf(' Who can see your data ', at));
	})();

	it('has its own heading id and states each thing Article 13 asks for', () => {
		expect(body).toMatch(/<h2 id="instants"/);
		for (const topic of [
			'What an instant holds:',
			'Who sees it:',
			'Not end to end encrypted:',
			'Why and on what basis:',
			'How long:',
			'Reports:',
			'Hide Instants:',
			'Copies:',
			'Erasure and export:'
		]) {
			expect(section, topic).toContain(topic);
		}
	});

	it('says the photo is taken in the app, sent to mutual followers and opened once', () => {
		expect(shown).toContain('take with the camera of the app');
		expect(shown).toContain('has no way to pick one from your device');
		expect(shown).toContain('the people who follow you and whom you follow');
		expect(shown).toContain('opens it once');
		expect(shown).toContain('an open whose answer is lost on the way still counts as opened');
		expect(shown).toContain('can still capture their screen');
	});

	it('says it is not end to end encrypted, has no address, and a reply is an encrypted chat message', () => {
		expect(shown).toContain('the server can read the photo');
		expect(shown).toContain('private file that has no web address');
		expect(shown).toContain('Reactions are not encrypted either');
		expect(shown).toContain('A reply to an instant is an ordinary chat message');
		expect(shown).toContain('the server cannot read it');
	});

	it('gives the basis, the windows, the archive, the unsend and the deletion', () => {
		expect(shown).toContain('Article 6(1)(b)');
		expect(shown).toContain('rests on the basis for reports and moderation in the table above');
		expect(shown).toContain('in the 24 hours after you send it');
		expect(shown).toContain('You can unsend it at any time');
		expect(shown).toContain('for 30 days from sending');
		expect(shown).toContain('usually within an hour after that');
		expect(shown).toContain('usually within two hours');
	});

	it('says what a report keeps, for how long, and that it is the only exception', () => {
		// instants.rs retire_instants: a held instant becomes a tombstone (state 5) and keeps its
		// row, so its caption, its opens and its reactions stay with the photo until
		// LOCK_ENDED_SQL drops the row when the hold ends.
		const code = readFileSync(
			new URL('../../../../crates/sn-social/src/instants.rs', import.meta.url),
			'utf8'
		).replace(/\r\n/g, '\n');
		expect(code).toContain('Those an\n    /// evidence hold names become tombstones');
		expect(code).toContain('the others are deleted with their opens and\n    /// reactions');
		expect(code).toContain('WHERE i.state IN (3, 5) AND NOT');
		expect(shown).toContain(
			'the service keeps the photo, its caption and the record of who opened it and what they reacted, for the moderators, for up to 60 days after the report'
		);
		// LOCK_ENDED_SQL runs in the hourly instants.purge job, so the row goes within that hour.
		expect(code).toContain('const EVERY: Duration = Duration::from_secs(3600)');
		expect(shown).toContain(
			'The service deletes all of it usually within an hour after the hold ends'
		);
		expect(shown).toContain('the only exception to the deletion above');
		expect(shown).toContain('only while a report about it is open or the hold has not ended');
		expect(shown).toContain('stay for 2 years');
		expect(shown).not.toContain('keeps the photo for moderators');
	});

	it('sends a statement of reasons only for an instant the author had not deleted', () => {
		// moderation.rs: author_told is false when the removed instant was deleted by its author.
		const code = readFileSync(
			new URL('../../../../crates/sn-safety/src/moderation.rs', import.meta.url),
			'utf8'
		).replace(/\r\n/g, '\n');
		expect(code).toContain('!removed.as_ref().is_some_and(|r| r.deleted_by_author)');
		expect(shown).toContain(
			'If a moderator removes an instant that you had not already deleted, you get a statement of reasons, as for a post'
		);
	});

	it('says who the author sees as having opened it, as visible_viewer keeps them', () => {
		const code = readFileSync(
			new URL('../../../../crates/sn-social/src/instants.rs', import.meta.url),
			'utf8'
		).replace(/\r\n/g, '\n');
		expect(code).toContain('u.state = 0');
		expect(code).toContain('b.blocker_id = u.id AND b.blocked_id = i.author_id');
		expect(code).toContain('b.blocker_id = i.author_id AND b.blocked_id = u.id');
		expect(shown).toContain(
			'People who blocked you, people you blocked and accounts that are no longer active are not shown'
		);
	});

	it('says an export is the own copy of the person, outside the file copies, gone after its link', () => {
		const backup = readFileSync(
			new URL('../../../../deploy/backup/snd-blobs-backup', import.meta.url),
			'utf8'
		);
		expect(backup).toContain("--exclude '*.priv' --exclude '*.tar'");
		const store = readFileSync(
			new URL('../../../../crates/sn-store/src/name.rs', import.meta.url),
			'utf8'
		).replace(/\r\n/g, '\n');
		expect(store).toContain('Ext::Tar => "tar"');
		expect(shown).toContain('An export you made is your own copy');
		expect(shown).toContain('deleting an instant later does not reach it');
		expect(shown).toContain(
			'the service deletes the export file from the server usually within two hours after its link expires, and the link expires 5 days after the export is made'
		);
		expect(shown).toContain('the off site copies of the files leave out export files too');
		expect(section).toContain('{{export_link_days}}');
	});

	it('says the photo is left out of the file copies and the database copies keep the row', () => {
		expect(shown).toContain('the photo file is left out of the off site copies of the files');
		expect(shown).toContain(
			'keep the row of an instant, with its caption, who opened it and their reactions'
		);
		expect(shown).toContain('without its photo');
	});

	it('says what erasure and the export do', () => {
		expect(shown).toContain('deletes your instants, their photos');
		expect(shown).toContain('the opens and reactions you left on other people');
		expect(shown).toContain('The export holds the instants that are still in Your instants');
		expect(shown).toContain('but no photo');
		expect(shown).toContain(
			'An instant that a report holds, with its photo, its caption and the record of who opened it and what they reacted, stays until its hold ends'
		);
		expect(shown).not.toContain('A photo that a report holds stays');
		// export_instants lists openers through visible_viewer, as Your instants does.
		expect(shown).toContain(
			'leaving out the same accounts that Your instants leaves out: people who blocked you, people you blocked and accounts that are no longer active'
		);
		expect(shown).not.toContain('for each account that opened it the number of the account');
	});

	it('types no figure: every span is a token, and the pinned ones are in the figures table', () => {
		for (const token of [
			'{{instant_hours}}',
			'{{instants_archive_days}}',
			'{{evidence_days}}',
			'{{report_days}}',
			'{{instant_purge}}',
			'{{file_removal}}'
		]) {
			expect(section, token).toContain(token);
		}
		expect(section).not.toMatch(/\b\d+[ -](?:day|hour|week|month|year)s?\b/i);
		for (const name of ['instant_hours', 'instant_purge', 'file_removal', 'note_purge']) {
			expect(name in FIXED_FIGURES, name).toBe(true);
		}
		expect(FIGURE_TOKENS).toContain('instants_archive_days');
	});

	it('is named in the legal bases, the visible list, the retention, the export and after deletion', () => {
		expect(text).toContain(
			'showing your profile, posts, notes and instants to the people you chose'
		);
		expect(text).toContain('Instants: the people who follow you and whom you follow');
		expect(text).toContain('Instants: people you sent one to can open it for 24 hours');
		expect(text).toContain('your instants with who opened them');
		expect(text).toContain(
			'An instant that someone reported stays for moderators until its hold ends'
		);
		expect(text).toContain(
			'with its photo, its caption and the record of who opened it and what they reacted'
		);
	});
});

describe('the privacy notice, claims that were checked against the code', () => {
	it('says the blob copy drops a deleted file at the first nightly run after seven days, and that failing backups keep older copies', () => {
		const backup = readFileSync(
			new URL('../../../../deploy/backup/snd-blobs-backup', import.meta.url),
			'utf8'
		);
		expect(backup).toMatch(/restic forget .*--keep-within 7d .*--max-unused 0 .*--prune/);
		expect(text).toContain(
			'A file deleted from the server leaves the off site copy of the files at the first nightly backup run after 7 days, as long as the nightly backups succeed; while they fail, older copies are kept.'
		);
		expect(text).not.toContain('A deleted file leaves the off site copy of the files within');
	});

	it('says the server also holds the identity sealed to a new device, and that a backup device keeps a key', () => {
		expect(text).toContain('sealed to the new device');
		expect(text).toContain('and so does the key kept by the device that writes it');
		expect(text).not.toContain('only sealed under your recovery key');
		expect(text).not.toContain('only your recovery key opens it');
	});

	it('says the provider of the off site copies can see names, sizes, checksums and markers', () => {
		expect(text).toContain('a checksum of each archived change of the database');
		expect(text).toContain('a marker for each finished base backup');
		expect(text).not.toContain('The provider holds only encrypted data');
	});

	it('says a file link works until the file leaves the server, not until the post is deleted', () => {
		expect(text).toContain('until the file leaves the server');
		expect(text).not.toContain('until the post is deleted');
	});

	it('says the passkey record holds more than the credential id and the public key', () => {
		expect(text).toContain('its use counter');
	});

	it('says the database error log has no shipped time limit', () => {
		expect(text).toContain("The database's own error log is not covered by that limit");
		const conf = readFileSync(
			new URL('../../../../deploy/postgresql.conf.d/snd.conf', import.meta.url),
			'utf8'
		);
		expect(conf).not.toMatch(/^\s*log_(rotation_age|truncate_on_rotation|filename)\b/m);
	});
});
