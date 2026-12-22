// A kind of decision the server answers 422 for on a kind of target is not offered, and the body
// of the request has exactly the keys the server accepts (sn-safety `check_combination`).
import { describe, expect, it } from 'vitest';
import {
	buildBody,
	canBlock,
	canPreserve,
	decisionsFor,
	emptyFields,
	groundFor,
	subjectOf
} from './action.ts';
import type { ModItem, TargetType } from './api.ts';

describe('the decisions offered', () => {
	it('lets a post take every decision', () => {
		expect(decisionsFor('post', false)).toEqual(['dismiss', 'remove', 'restrict', 'suspend_user']);
	});

	it('lets a comment be removed or its author suspended, not restricted', () => {
		expect(decisionsFor('comment', false)).toEqual(['dismiss', 'remove', 'suspend_user']);
		expect(decisionsFor('note', false)).toEqual(['dismiss', 'remove', 'suspend_user']);
	});

	it('lets an instant be removed or its sender suspended, not restricted', () => {
		expect(decisionsFor('instant', false)).toEqual(['dismiss', 'remove', 'suspend_user']);
		expect(decisionsFor('instant', true)).toEqual([
			'dismiss',
			'remove',
			'suspend_user',
			'close_gone'
		]);
	});

	it('names an instant by its report and suspends the sender account', () => {
		const item = {
			report: { id: '41', target_type: 'instant', target_id: '77', category: 'terms_spam' },
			target: null
		} as unknown as ModItem;
		expect(subjectOf(item)).toMatchObject({
			type: 'instant',
			id: '77',
			name: 'the instant in this report',
			account: "the sender's account",
			because: 'This instant'
		});
	});

	it('lets an account be restricted or suspended, not removed', () => {
		expect(decisionsFor('user', false)).toEqual(['dismiss', 'restrict', 'suspend_user']);
	});

	it('lets a message be restricted or its sender suspended, not removed', () => {
		expect(decisionsFor('message', false)).toEqual(['dismiss', 'restrict', 'suspend_user']);
	});

	it('lets a notice not yet mapped only be dismissed, even when it is gone', () => {
		expect(decisionsFor('unknown', false)).toEqual(['dismiss']);
		expect(decisionsFor('unknown', true)).toEqual(['dismiss']);
	});

	it.each(['post', 'comment', 'user', 'message'] as TargetType[])(
		'offers closing as gone for a %s only once it is known to be gone',
		(type) => {
			expect(decisionsFor(type, false)).not.toContain('close_gone');
			expect(decisionsFor(type, true)).toContain('close_gone');
		}
	);

	it('holds evidence for content that has files, never with closing as gone', () => {
		expect(canPreserve('post', 'remove')).toBe(true);
		expect(canPreserve('user', 'suspend_user')).toBe(true);
		expect(canPreserve('post', 'close_gone')).toBe(false);
		expect(canPreserve('unknown', 'dismiss')).toBe(false);
		// The report of an instant already holds its photo; a decision adds nothing to the hold.
		expect(canPreserve('instant', 'remove')).toBe(false);
		expect(canPreserve('instant', 'dismiss')).toBe(false);
		expect(canPreserve('message', 'restrict')).toBe(false);
		expect(canPreserve('post', '')).toBe(false);
	});

	it('blocks the same files again only with the removal of a post', () => {
		expect(canBlock('post', 'remove')).toBe(true);
		expect(canBlock('post', 'restrict')).toBe(false);
		expect(canBlock('comment', 'remove')).toBe(false);
	});

	it('suggests the ground from the category, which the moderator may change', () => {
		expect(groundFor('illegal_hate')).toBe('illegal_content');
		expect(groundFor('terms_spam')).toBe('terms');
	});
});

describe('the body of the request', () => {
	const f = { ...emptyFields('terms'), reference: 'r', facts: 'f' };

	it('has exactly the keys the server accepts', () => {
		const body = buildBody({ type: 'post', id: '1', name: 'x' }, { ...f, decision: 'dismiss' }, [
			'1'
		]);
		expect(Object.keys(body).sort()).toEqual(
			[
				'action',
				'block_reupload',
				'facts',
				'ground',
				'preserve',
				'reference',
				'report_ids',
				'target_id',
				'target_type'
			].sort()
		);
	});

	it('leaves out a flag the decision cannot carry, so the server never answers 422 for it', () => {
		const body = buildBody(
			{ type: 'user', id: '1', name: 'x' },
			{ ...f, decision: 'restrict', blockReupload: true, preserve: true },
			['1']
		);
		expect(body.block_reupload).toBe(false);
		expect(body.preserve).toBe(true);
		const gone = buildBody(
			{ type: 'post', id: '1', name: 'x' },
			{ ...f, decision: 'close_gone', preserve: true },
			['1']
		);
		expect(gone.preserve).toBe(false);
	});

	it('names a message or a notice by the id of its report, as the server asks', () => {
		const item = {
			report: { id: '33', target_type: 'message', target_id: null, category: 'terms_spam' },
			target: null
		} as unknown as ModItem;
		expect(subjectOf(item)).toMatchObject({ type: 'message', id: '33' });
		const unknown = {
			report: { id: '34', target_type: 'unknown', target_id: null },
			target: null
		} as unknown as ModItem;
		expect(subjectOf(unknown)).toMatchObject({ type: 'unknown', id: '34' });
	});

	it('names a post by its author, with hidden characters shown and the name isolated', () => {
		const item = {
			report: { id: '3', target_type: 'post', target_id: '9', category: 'terms_spam' },
			target: { id: '9', author: { id: '5', username: 'ada_l', display_name: 'A‮b' }, caption: '' }
		} as unknown as ModItem;
		expect(subjectOf(item)).toMatchObject({
			type: 'post',
			id: '9',
			name: 'the post by ⁨A[U+202E]b⁩'
		});
	});
});
