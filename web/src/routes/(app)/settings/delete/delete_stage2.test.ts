import { describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { Me, Meta } from '#lib/api/types.ts';
import { legalMeta } from '../../../../../test/fixtures/legal_meta.ts';

// The delete screen says what outlives erasure, and with learned ranking configured that includes
// the profile and the training rows (privacy notice, "What stays after you delete your account").
let kept: Meta | null = null;
vi.mock('$app/state', () => ({ page: { params: {}, url: new URL('http://localhost/') } }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('#lib/meta.ts', () => ({
	keptMeta: () => kept,
	loadMeta: () => Promise.resolve(kept),
	refreshMeta: () => Promise.resolve(kept)
}));

const { setMe } = await import('#lib/auth/session.svelte.ts');
const { user } = await import('#lib/feed/test-support.ts');
const { default: Page } = await import('./+page.svelte');

const account = (): Me =>
	({
		user: user('1', 'ada'),
		role: 'user',
		is_minor: false,
		settings: {
			feed_mode_default: 'chronological',
			reels_mode_default: 'popular',
			is_private: false,
			show_activity: true
		},
		bio: '',
		pending_deletion_at: null,
		has_password: true,
		security_events_since_last_seen: 0
	}) as Me;

const html = (meta: Meta | null) => {
	kept = meta;
	setMe(account());
	return render(Page, { props: {} })
		.body.replace(/<!--.*?-->/g, '')
		.replace(/<[^>]+>/g, ' ');
};

describe('the delete screen and learned ranking', () => {
	it('shows the kept profile and training rows only where it is configured', () => {
		const off = html(legalMeta());
		expect(off).not.toContain('training files');
		const down = html(
			legalMeta({ rank_stage2: false, rank_configured: true, rank_records_days: 14 })
		);
		expect(down).toContain('your rows in the training files');
		expect(down).toContain('at most 14 days after they were built');
		const on = html(legalMeta({ rank_stage2: true, rank_configured: true, rank_records_days: 9 }));
		expect(on).toContain('at most 9 days after they were built');
	});

	it('shows nothing about it before the server has answered', () => {
		expect(html(null)).not.toContain('training files');
	});
});
