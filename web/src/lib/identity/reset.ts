// The identity reset of DESIGN 4.10.2, for a user who lost every device and the recovery key: a
// new identity, sent to POST /me/identity/reset with the password or passkey step up and, from a
// session younger than 24 hours, one unused recovery code, aimed at the seq read and the user it
// is for, then the new recovery kit. The server revokes every device and keeps this session,
// unbound (DECISIONS Revision 43). History is lost, which the page says before anything else.

import type { SessionView } from '#lib/api/types.ts';
import { resetSessionHours } from '#lib/limits.ts';
import {
	IdentityChangeError,
	changeIdentity,
	changeModule,
	newIdentity,
	serverIdentity,
	type ChangeIO
} from './change.ts';

// auth.identity_reset_session_hours, which GET /meta publishes: a session at least this old needs no
// recovery code.
//
// Whether this browser's session is younger than that from its creation, or null when the list does
// not name the current session or the server published no figure.
export function sessionIsYoung(
	sessions: SessionView[],
	now = Date.now(),
	hours: number | null = resetSessionHours()
): boolean | null {
	if (hours === null) return null;
	const current = sessions.find((s) => s.current);
	if (!current) return null;
	const created = Date.parse(current.created_at);
	if (Number.isNaN(created)) return null;
	return now - created < hours * 3_600_000;
}

// `password`: the step up, or null after a passkey step up on this session. `recoveryCode`: as
// typed, or null; the server removes spaces and hyphens.
export type ResetIO = ChangeIO & { password: string | null; recoveryCode: string | null };

// `supersede`: a change whose resend the server keeps refusing is kept, and this reset gets a
// record of its own aimed at the same base (DECISIONS Revision 46).
export function resetIdentity(io: ResetIO, supersede = false): Promise<void> {
	const code = io.recoveryCode?.trim() || null;
	return changeIdentity(
		io,
		{ password: io.password, code },
		async () => {
			const mod = await changeModule(io);
			const base = await serverIdentity(io.userId);
			if (!base) throw new IdentityChangeError('no_identity');
			const made = newIdentity(mod);
			return { kind: 'reset', base, request: { new_identity: made.identity }, made };
		},
		supersede
	);
}
