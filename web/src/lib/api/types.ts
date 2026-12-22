// The JSON shapes of the HTTP API (DESIGN 4.4.2). Ids are decimal strings, timestamps RFC 3339
// strings in UTC, binary data standard base64 (DESIGN 4.4.1).

export type Id = string;
export type Timestamp = string;
export type Base64 = string;

// A page of a cursor paged list (sn_core::Page).
export type Page<T> = { items: T[]; next_cursor: string | null };

// sn_media::UploadPurpose in snake case (DESIGN 4.2.6).
export type UploadPurpose =
	| 'post_image'
	| 'instant_image'
	| 'post_video'
	| 'reel_video'
	| 'story_video'
	| 'avatar'
	| 'chat_attachment'
	| 'history_archive'
	| 'backup';

export type Rendition = { url: string; width: number; height: number };

export type ImageRef = {
	thumbhash: Base64;
	width: number;
	height: number;
	renditions: Rendition[];
};

export type UserBrief = {
	id: Id;
	username: string;
	display_name: string;
	avatar: ImageRef | null;
	is_private: boolean;
};

export type Settings = {
	feed_mode_default: 'ranked' | 'chronological';
	reels_mode_default: 'ranked' | 'popular';
	is_private: boolean;
	show_activity: boolean;
	// Left out by a server older than notes.
	hide_notes?: boolean;
};

export type Me = {
	user: UserBrief;
	role: 'user' | 'moderator' | 'admin';
	is_minor: boolean;
	settings: Settings;
	bio: string;
	pending_deletion_at: Timestamp | null;
	has_password: boolean;
	security_events_since_last_seen: number;
};

export type IdentityUpload = {
	identity_key: Base64;
	escrow: Base64;
	escrow_salt: Base64;
};

export type SecurityEvent = {
	action:
		| 'auth.recovery_used'
		| 'auth.password_changed'
		| 'auth.passkey_added'
		| 'auth.passkey_removed'
		| 'auth.recovery_codes_regenerated'
		| 'identity.rotated'
		| 'identity.reset'
		| 'device.certified'
		| 'device.revoked'
		| 'auth.login_failed_burst';
	at: Timestamp;
};

export type Relationship = {
	following: 'none' | 'requested' | 'following';
	followed_by: boolean;
	muting: boolean;
};

export type Profile = {
	user: UserBrief;
	bio: string;
	post_count: number;
	follower_count: number;
	following_count: number;
	relationship: Relationship | null;
	can_view_posts: boolean;
};

// sn_media::worker::FailCode in snake case (DESIGN 4.2.6).
export type FailCode =
	| 'unsupported_format'
	| 'bad_container'
	| 'too_many_pixels'
	| 'too_large'
	| 'too_small'
	| 'corrupt'
	| 'too_long'
	| 'not_vertical'
	| 'no_video_stream'
	| 'frame_rate_too_high'
	| 'timeout'
	| 'killed'
	| 'internal';

export type MediaView = {
	id: Id;
	kind: 'image' | 'video';
	state: 'uploaded' | 'processing' | 'ready' | 'failed';
	failure: FailCode | null;
	width: number | null;
	height: number | null;
	duration_ms: number | null;
	thumbhash: Base64 | null;
	renditions: Rendition[];
	poster: Rendition | null;
	hls: string | null;
};

export type PostView = {
	id: Id;
	author: UserBrief;
	kind: 'photo' | 'video' | 'reel' | 'story';
	state: 'processing' | 'published' | 'failed' | 'removed';
	caption: string;
	media: MediaView[];
	created_at: Timestamp;
	published_at: Timestamp | null;
	expires_at: Timestamp | null;
	counts: { likes: number; comments: number };
	liked: boolean;
};

// GET /users/{user_id}/posts (DESIGN 4.2.8, 4.4.3): on the author's own first page, `unpublished`
// holds their processing and failed posts, newest first, at most 50; absent otherwise.
export type ProfilePage = Page<PostView> & { unpublished?: PostView[] };

export type CommentView = {
	id: Id;
	post_id: Id;
	author: UserBrief;
	body: string;
	created_at: Timestamp;
};

export type FeedPage = {
	items: PostView[];
	next_cursor: string | null;
	request_id: string;
	mode: 'ranked' | 'chronological' | 'popular';
};

export type StoryTrayEntry = {
	user: UserBrief;
	latest_story_at: Timestamp;
	story_count: number;
};

export type Notification = {
	id: Id;
	kind:
		| 'like'
		| 'comment'
		| 'follow'
		| 'follow_request'
		| 'follow_approved'
		| 'statement'
		| 'report_decision';
	actor: UserBrief | null;
	post_id: Id | null;
	comment_id: Id | null;
	statement_id: Id | null;
	report_id: Id | null;
	created_at: Timestamp;
	read: boolean;
};

export type SessionView = {
	id: Id;
	created_at: Timestamp;
	last_seen_at: Timestamp;
	user_agent: string;
	current: boolean;
};

export type PasskeyView = {
	credential_id: string;
	name: string;
	created_at: Timestamp;
	last_used_at: Timestamp | null;
};

export type StorageView = {
	total_bytes: number;
	total_limit: number;
	day_bytes: number;
	day_limit: number;
};

export type OwnDevice = {
	id: Id;
	name: string;
	signature_key: Base64;
	certificate: Base64 | null;
	issued_at_ms: number | null;
	expires_at_ms: number | null;
	created_at: Timestamp;
	state: 'pending' | 'active' | 'revoked';
	// The identity sequence the certificate was issued under; null while pending.
	identity_seq?: number | null;
};

export type DirectoryDevice = {
	id: Id;
	signature_key: Base64;
	certificate: Base64;
	issued_at_ms: number;
	expires_at_ms: number;
};

export type Directory = {
	user_id: Id;
	identity_key: Base64;
	identity_seq: number;
	prev_identity_key: Base64 | null;
	rotation_signature: Base64 | null;
	rotation_due: boolean;
	identity_reset_at: Timestamp | null;
	devices: DirectoryDevice[];
};

export type ConversationMember = {
	user: UserBrief;
	state: 'requested' | 'accepted' | 'left' | 'declined' | 'removed';
};

export type Conversation = {
	id: Id;
	group_id: Base64;
	is_direct: boolean;
	admin_user_id: Id | null;
	members: ConversationMember[];
	my_state: 'requested' | 'accepted';
	epoch: number;
	last_seq: number;
	my_acked_seq: number | null;
	pending_removals: Id[];
};

export type Envelope = {
	conversation_id: Id;
	seq: number;
	sender_device_id: Id;
	content_type: 'application' | 'proposal' | 'commit';
	epoch: number;
	mls_message: Base64;
	declared: { adds: Id[]; removes: Id[] } | null;
	created_at: Timestamp;
};

export type WelcomeView = {
	id: Id;
	conversation_id: Id;
	commit_seq: number;
	welcome: Base64;
};

export type PendingAdd = {
	conversation_id: Id;
	device_id: Id;
	user_id: Id;
	readd: boolean;
	claimed_by: Id | null;
};

export type StatementView = {
	id: Id;
	action: 'remove' | 'restrict' | 'suspend_user';
	target_type: 'post' | 'comment' | 'note' | 'instant' | 'user' | 'message';
	target_id: Id | null;
	ground: 'illegal_content' | 'terms';
	reference: string;
	facts: string;
	automated: boolean;
	redress: string;
	created_at: Timestamp;
};

export type NoticeStatus = {
	id: Id;
	state: 'open' | 'actioned' | 'dismissed';
	received_at: Timestamp;
	decided_at: Timestamp | null;
	decision: string | null;
};

// The report and notice categories (DESIGN 4.4.3).
export type Category =
	| 'illegal_csam'
	| 'illegal_terrorism'
	| 'illegal_hate'
	| 'illegal_threat'
	| 'illegal_privacy'
	| 'illegal_ip'
	| 'illegal_other'
	| 'terms_nudity'
	| 'terms_harassment'
	| 'terms_spam'
	| 'terms_self_harm'
	| 'terms_impersonation'
	| 'terms_other';

export type ReportedMessage = {
	conversation_id: Id;
	seq: number;
	sender_device_id: Id | null;
	plaintext: string;
	ciphertext_retained: boolean;
	plaintext_verified: false;
};

export type QueueItem = {
	report: {
		id: Id;
		source: 'user_report' | 'notice';
		category: Category;
		explanation: string;
		target_type: 'unknown' | 'post' | 'comment' | 'note' | 'instant' | 'user' | 'message';
		target_id: Id | null;
		target_url: string | null;
		message: ReportedMessage | null;
		created_at: Timestamp;
	};
	target: PostView | CommentView | UserBrief | null;
	open_reports_on_target: number;
};

// The answer of GET /meta (DESIGN 4.4.3).
export type Meta = {
	product_name: string;
	source_url: string;
	licence: 'AGPL-3.0';
	terms_version: number;
	min_age: number;
	signup_mode: 'open' | 'invite' | 'closed';
	chat_enabled: boolean;
	video_enabled: boolean;
	ranked_enabled: boolean;
	// How many days an author keeps sent Instants in their archive (instants.archive_days).
	instants_archive_days: number;
	// Where the client fetches a sealed attachment from, ending in a slash (`/m/` on the media host).
	public_media_prefix: string;
	// The wait, in days, before a deleted account is erased. Absent from a server that does not say.
	deletion_grace_days?: number;
	// Every span of time the privacy notice and the terms state, in days, as the server is
	// configured. Absent from a server that does not say, and then the legal pages say they need it.
	retention?: {
		export_link_days: number;
		audit_log_days: number;
		report_days: number;
		notification_days: number;
		evidence_days: number;
		chat_message_days: number;
		session_days: number;
		session_idle_days: number;
	};
	// Who runs this instance, from the server's configuration. Absent from a server that does not say.
	operator?: OperatorMeta;
	// The limits the screens put in words, as configured. Absent from a server that does not say.
	limits?: {
		max_video_duration_ms: number;
		signup_resume_minutes: number;
		identity_reset_session_hours: number;
	};
	// Whether a model orders the feeds of Ranked right now (configured, loaded and its files within
	// the days the operator keeps them), whether the operator configured learned ranking at all, and,
	// only then, the days the operator keeps the files made from the records. Absent from a server
	// that does not say.
	rank_stage2?: boolean;
	rank_configured?: boolean;
	rank_records_days?: number;
	// How long a note is read, in hours; left out by a server older than notes.
	note_hours?: number;
};

// What the operator of an instance published about themselves; every detail may be null. They are
// text written by the operator, shown as text, and a link is made only from https or mailto.
export type OperatorMeta = {
	// True once the name, the privacy contact, the supervisory authority and the country are given.
	published: boolean;
	name: string | null;
	postal_address: string | null;
	privacy_contact: string | null;
	supervisory_authority_name: string | null;
	supervisory_authority_url: string | null;
	country: string | null;
	eu_representative: string | null;
	dpo_contact: string | null;
	// Where the data goes outside the European Economic Area; the word none says nowhere.
	transfers: string | null;
	// The languages the operator answers in.
	contact_languages: string | null;
	// The providers that handle data for the operator, when it names any.
	processors: string | null;
};

// The error body of every 4xx and 5xx (DESIGN 4.4.1).
export type ErrorBody = {
	error: { code: string; message: string; extra?: Record<string, unknown> };
};
