// Suspending through a post, a comment or a message suspends the account of its author. The
// confirmation and the preview say exactly that, never "the account the post by Alice".
import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import Preview from '../../routes/(app)/mod/Preview.svelte';
import { buildBody, emptyFields, subjectOf, whatOf } from './action.ts';
import type { ModItem } from './api.ts';
import { sureSuspend } from './sentences.ts';

const user = (id: string, name: string) => ({
	id,
	username: `u${id}`,
	display_name: name,
	avatar: null,
	is_private: false
});
const item = (type: string, target: unknown): ModItem =>
	({
		report: {
			id: '5',
			source: 'user_report',
			category: 'terms_spam',
			explanation: '',
			target_type: type,
			target_id: '9',
			target_url: null,
			message: null,
			created_at: '2026-12-01T10:00:00Z'
		},
		target,
		open_reports_on_target: 1,
		decided_by: 'moderator',
		no_eligible_decider: false
	}) as unknown as ModItem;

const ALICE = user('2', 'Alice');
const post = item('post', { id: '9', author: ALICE });
const comment = item('comment', { id: '9', author: ALICE });
const account = item('user', ALICE);
const message = item('message', null);

describe('the words of a suspension', () => {
	it('name the account of the author, with the post as the reason', () => {
		const s = subjectOf(post);
		expect(whatOf('suspend_user', s)).toEqual({ verb: 'Suspend', rest: "⁨Alice⁩'s account" });
		expect(sureSuspend(s.account!, s.because ?? null)).toBe(
			"Suspend ⁨Alice⁩'s account? This post is the reason. The owner is told why, and this screen cannot undo it."
		);
	});

	it('name the account of the author of a comment, with the comment as the reason', () => {
		const s = subjectOf(comment);
		expect(sureSuspend(s.account!, s.because ?? null)).toMatch(
			/^Suspend ⁨Alice⁩'s account\? This comment is the reason\./
		);
	});

	it('name an account without a reason that is a post', () => {
		const s = subjectOf(account);
		expect(sureSuspend(s.account!, s.because ?? null)).toBe(
			"Suspend ⁨Alice⁩'s account? The owner is told why, and this screen cannot undo it."
		);
		expect(whatOf('suspend_user', s).rest).not.toMatch(/the account of|the post/);
	});

	it('name the sender of a message', () => {
		const s = subjectOf(message);
		expect(sureSuspend(s.account!, s.because ?? null)).toMatch(
			/^Suspend the sender's account\? This message is the reason\./
		);
	});

	it('leave the other decisions on the content itself', () => {
		expect(whatOf('remove', subjectOf(post))).toEqual({
			verb: 'Remove',
			rest: 'the post by ⁨Alice⁩'
		});
	});

	it('are what the preview says it will do', () => {
		const s = subjectOf(post);
		const body = buildBody(
			s,
			{ ...emptyFields('terms'), decision: 'suspend_user', reference: 'r', facts: 'f' },
			['5']
		);
		const out = render(Preview, { props: { body, what: whatOf('suspend_user', s) } }).body.replace(
			/<!--.*?-->/g,
			''
		);
		expect(out).toContain("Suspend</strong> ⁨Alice⁩'s account");
		expect(out).not.toMatch(/account the|the post by/);
	});
});
