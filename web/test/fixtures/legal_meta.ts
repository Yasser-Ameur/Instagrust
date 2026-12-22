import type { Meta } from '#lib/api/types.ts';

// An answer of GET /meta with every figure the legal pages show, each different from the shipped
// default, so a test sees the page follow the server and not the text it was written with.
export function legalMeta(over: Partial<Meta> = {}): Meta {
	return {
		product_name: 'Example',
		source_url: 'https://code.example.org/',
		licence: 'AGPL-3.0',
		terms_version: 4,
		min_age: 15,
		signup_mode: 'open',
		chat_enabled: true,
		video_enabled: true,
		ranked_enabled: true,
		instants_archive_days: 30,
		public_media_prefix: '/m/',
		deletion_grace_days: 21,
		retention: {
			export_link_days: 5,
			audit_log_days: 1095,
			report_days: 730,
			notification_days: 120,
			evidence_days: 60,
			chat_message_days: 14,
			session_days: 45,
			session_idle_days: 20
		},
		limits: {
			max_video_duration_ms: 90_000,
			signup_resume_minutes: 25,
			identity_reset_session_hours: 72
		},
		rank_stage2: false,
		operator: {
			published: true,
			name: 'Example Association',
			postal_address: '1 Example Street\n1000 Example City',
			privacy_contact: 'privacy@example.org',
			supervisory_authority_name: 'Example Data Protection Authority',
			supervisory_authority_url: 'https://dpa.example.org/complaints',
			country: 'Examplia',
			eu_representative: null,
			dpo_contact: null,
			transfers: 'none',
			contact_languages: 'English, French',
			processors: 'Example Hosting Ltd'
		},
		...over
	};
}
