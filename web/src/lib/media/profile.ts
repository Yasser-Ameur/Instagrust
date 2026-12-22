// The profile settings: display name and bio through PATCH /me, checked first by the server's
// own rules, and the profile photo through an avatar upload and PUT /me/avatar (DESIGN 4.4.3).
import { ApiFailure, api } from '#lib/api/client.ts';
import type { Me, MediaView, UserBrief } from '#lib/api/types.ts';
import { me, setMe } from '#lib/auth/session.svelte.ts';
import { BIO_MAX, DISPLAY_NAME_MAX, profileTextProblem } from './text.ts';
import { UploadFailure, sleep, uploadFile } from './upload.ts';

// A medium that ended failed, with its failure code, or that was not ready within the wait limit
// ('taking_long').
export class MediaFailed extends Error {
	code: string;
	constructor(code: string) {
		super(code);
		this.name = 'MediaFailed';
		this.code = code;
	}
}

export type ProfileFields = { display_name: string; bio: string };

// The field a 422 from PATCH /me is about: the only field the patch held, else none (the form).
export function refusedField(patch: Partial<ProfileFields>): keyof ProfileFields | null {
	const keys = Object.keys(patch) as (keyof ProfileFields)[];
	return keys.length === 1 ? keys[0] : null;
}

export function validateProfile(fields: ProfileFields): { display_name?: string; bio?: string } {
	const errors: { display_name?: string; bio?: string } = {};
	const name = profileTextProblem(fields.display_name, DISPLAY_NAME_MAX);
	const bio = profileTextProblem(fields.bio, BIO_MAX);
	if (name) errors.display_name = name;
	if (bio) errors.bio = bio;
	return errors;
}

// The fields that differ from what the server holds, or null when nothing changed.
export function profilePatch(current: Me, fields: ProfileFields): Partial<ProfileFields> | null {
	const patch: Partial<ProfileFields> = {};
	if (fields.display_name !== current.user.display_name) patch.display_name = fields.display_name;
	if (fields.bio !== current.bio) patch.bio = fields.bio;
	return Object.keys(patch).length === 0 ? null : patch;
}

const POLL_MS = 1000;
const WAIT_LIMIT_MS = 60_000;

// PUT /me/avatar takes only a ready medium (409 otherwise), so the processing is awaited by
// reading GET /media/{id} until it is ready or failed. A read that fails for the network or the
// server is tried again at the next turn. Past the wait limit the wait stops: the photo is not
// set, and the user is asked to try again in a minute (MediaFailed 'taking_long').
async function untilReady(
	media: MediaView,
	signal: AbortSignal | undefined,
	pollMs: number,
	timeoutMs: number
): Promise<MediaView> {
	const started = Date.now();
	let current = media;
	while (current.state !== 'ready') {
		if (current.state === 'failed') throw new MediaFailed(current.failure ?? 'internal');
		if (Date.now() - started >= timeoutMs) throw new MediaFailed('taking_long');
		await sleep(pollMs, signal);
		try {
			current = await api<MediaView>('GET', `/media/${encodeURIComponent(media.id)}`, undefined, {
				signal
			});
		} catch (e) {
			const transient = e instanceof ApiFailure && (e.status === 0 || e.status >= 500);
			if (!transient) throw e;
		}
	}
	return current;
}

// Uploads the prepared photo as an avatar, waits for it to be processed and makes it the
// profile photo. The session store takes the server's UserBrief after its 200, never before.
export async function changeAvatar(
	blob: Blob,
	onProgress: (sent: number, total: number) => void,
	opts: { signal?: AbortSignal; pollMs?: number; timeoutMs?: number } = {}
): Promise<UserBrief> {
	const { signal } = opts;
	const { media } = await uploadFile(blob, 'avatar', onProgress, { signal });
	if (!media) throw new UploadFailure('server');
	const ready = await untilReady(
		media,
		signal,
		opts.pollMs ?? POLL_MS,
		opts.timeoutMs ?? WAIT_LIMIT_MS
	);
	const brief = await api<UserBrief>('PUT', '/me/avatar', { media_id: ready.id }, { signal });
	if (me.value) setMe({ ...me.value, user: brief });
	return brief;
}
