// Sending an attachment: the part that reaches the upload code, kept apart from attachments.ts so
// the thread screen loads it only when a file is chosen (the route budget counts what a screen
// loads before it renders). The chat loads this file with itself and the thread screen calls it
// through `Chat.sendFile`: a screen or a module of its own that reached the API client without the
// error words split the shared chunk of the whole app in two, one more file for every route.
import { UploadFailure, discardUpload, uploadFile } from '#lib/media/upload.ts';
import {
	AttachmentError,
	Said,
	describeFile,
	sealAttachment,
	type AttachmentRef,
	type StreamModule
} from './attachments.ts';
import type { Chat } from './conversations.ts';
import { ATTACH } from './words.ts';

export type SendInput = { file: File | Blob; voice?: { durationMs: number } };

// Checks the limits, seals, uploads, registers, and only then makes the message. A failure before
// the message leaves nothing in the outbox or the log: an upload that failed, was cancelled or was
// never registered is discarded at once (DELETE /uploads/{id}), and one the discard did not reach
// is released by the server after 24 hours (DESIGN 4.4.3).
export async function sendAttachment(
	chat: Chat,
	mod: StreamModule,
	id: string,
	input: SendInput,
	opts: { signal?: AbortSignal; onProgress?: (fraction: number) => void } = {}
) {
	const file = input.file as File;
	const d = describeFile(
		{ size: file.size, type: file.type ?? '', name: file.name ?? '' },
		{ voice: !!input.voice }
	);
	if (!d.ok) throw new AttachmentError(d.reason, !!input.voice);
	await chat.canSend(id);
	const sealed = await sealAttachment(mod, file);
	let upload: string | null = null;
	const done = await uploadFile(
		sealed.blob,
		'chat_attachment',
		(sent, total) => opts.onProgress?.(total > 0 ? sent / total : 1),
		{ signal: opts.signal, discardOnFailure: true, onCreated: (made) => (upload = made) }
	);
	try {
		if (typeof done.blob !== 'string' || !/^[0-9a-f]{64}\.bin$/.test(done.blob))
			throw new UploadFailure('server');
		await chat.http<void>('POST', '/attachments', { blob: done.blob });
	} catch (e) {
		// Completed and not named by a message: the server gives its bytes and blob back now.
		if (upload !== null) void discardUpload(upload);
		throw e;
	}
	const ref: AttachmentRef = {
		kind: d.kind,
		blob: done.blob,
		key: sealed.key,
		sha256: sealed.sha256,
		size: file.size,
		mime: d.mime,
		name: d.name,
		width: null,
		height: null,
		duration_ms: input.voice ? Math.round(input.voice.durationMs) : null
	};
	return chat.sendAttachment(id, ref);
}

// The sentence for a failure of the send, for the line above the composer.
export function attachFailure(e: unknown): string | null {
	if (e instanceof AttachmentError && e.voice && e.reason === 'empty') return ATTACH.voiceTooShort;
	if (e instanceof AttachmentError)
		return { empty: ATTACH.empty, too_large: ATTACH.tooLarge, type: ATTACH.typeRefused }[e.reason];
	if (e instanceof UploadFailure)
		switch (e.kind) {
			case 'quota_daily':
				return ATTACH.quotaDaily;
			case 'quota_total':
				return ATTACH.quotaTotal;
			case 'too_large':
				return ATTACH.tooLarge;
			case 'unsupported_type':
				return ATTACH.typeRefused;
			case 'network':
			case 'unavailable':
				return ATTACH.network;
			case 'busy':
			case 'open_uploads':
				return ATTACH.busy;
			case 'signed_out':
				return ATTACH.signedOut;
			default:
				return ATTACH.failed;
		}
	return null;
}

// `sendAttachment` for a screen: a failure that has a sentence is thrown as a `Said` carrying it.
export async function sendAttachmentSaid(
	...args: Parameters<typeof sendAttachment>
): ReturnType<typeof sendAttachment> {
	try {
		return await sendAttachment(...args);
	} catch (e) {
		const said = attachFailure(e);
		throw said === null ? e : new Said(said);
	}
}
