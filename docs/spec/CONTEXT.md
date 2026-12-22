# Glossary

Revision 3. This is the vocabulary of the product and its code: one word per thing, one thing per word. Anyone who needs a noun that is not here adds it here first, in this format, before using it anywhere else. The product name appears in `product.toml` only, so this glossary calls it "the product".

Where the words bind (the maintainers' ruling):

- **User facing text, API field names and route paths, database columns, and document prose** use the glossary terms and avoid the banned synonyms of the last section, with exactly the exceptions that table states.
- **Rust and TypeScript identifiers** follow the glossary where that is cheap: a new identifier always does, and an existing one is renamed when the rename stays inside one crate. Crate names (`sn-accounts`) and established type names from libraries are left as they are.

## People and identity

## User
One person's record on the product: username, profile fields, settings, credentials.
Not: a device, a session or a profile (the profile is the public part of a user).
Identified by: `users.id`, a 64 bit Id; also carries a dense id.
Relates to: zero or more sessions, passkeys, devices and posts; at most one identity key.

## Profile
The public facing part of a user: username, display name, bio, avatar, counts and the posts grid.

## Username
The unique handle of a user, 3 to 30 characters from `A-Z a-z 0-9 _ .`, unique without regard to case.

## Dense id
A 32 bit integer assigned to each user in sign up order, used only inside the server process as the key of in-memory structures. Never exposed in the API.

## Private user
A user whose posts, stories and follower lists are visible only to approved followers. Minors are private by default.

## Minor
A user whose `adult_from` date is in the future. The minimum age is 16 by default and the operator sets it within 13 to 21 (`auth.min_age_years`), so a minor is as old as the minimum age up to 17. The age of an adult, 18, is fixed.

## Role
What a user may do beyond normal use: `user`, `moderator` or `admin`.

## Session
A signed-in browser context: a random token in the `sid` cookie and a `sessions` row holding the token's SHA-256. It rotates after 24 hours of use, and the previous token stays valid for 60 s.
Not: a device.

## Step up
Proof, for a sensitive action, that the person at the keyboard is the user: the password in the request, or a passkey assertion made on this session within the last 10 minutes.
Not: a recent sign in. A fresh session alone never counts.

## Security event
An audited change to the user's credentials, identity or devices, shown as a banner on every device of the user at its next request.

## Passkey
A WebAuthn credential registered to a user. It is the primary way to sign in.

## Password
The fallback sign in factor, stored as an Argon2id PHC string.

## Recovery code
One of ten single use codes, each 12 Crockford base32 characters (60 bits), that let the user set a new password when no passkey works.
Not: the recovery key. Never call one by the other's name.

## Recovery key
32 random bytes, shown once as 52 Crockford base32 characters, from which the keys for the identity escrow and for backups are derived. The server never sees it.
Not: a recovery code.

## Recovery kit
The one screen that shows the recovery codes and the recovery key together and checks that the user can read the key back. It is shown at sign up, and again with a new recovery key after an identity rotation or reset.

## Identity key
A user's Ed25519 public key, created in the browser and stored in the sign up transaction. Every device certificate of the user is signed by it. It has a sequence number that grows by one at each rotation or reset.

## Identity seed
The 32 byte private half of the identity key. It is held in the local store of every active device of the user, and escrowed on the server encrypted under the recovery key.
Not: the recovery key.

## Device certificate
The 64 byte Ed25519 signature by the identity seed over a device's user id, device id, signature key, issue time and expiry time. Its validity is at most 14 days, and active devices renew it before it lapses. It makes a device active.

## Identity rotation
Replacing the identity key after a device is revoked. The old seed signs the hand-over to the new key, the remaining devices get new certificates, and contacts accept it without a warning because the signature comes from the key they pinned.

## Pinned identity
The identity key and sequence number a device holds for another user. It is first set when the device sees the user, or inherited from the user's other device through a link archive or a backup. A rotation signed by the pinned key moves the pin; any other change triggers a warning.

## Identity reset
Replacing a user's identity key without the old key, after every device and the recovery key are lost. It needs step up, and either a session older than `auth.identity_reset_session_hours` (24 by default) or a recovery code. It revokes all devices and warns every contact, and chat history is lost.

## Invite code
A single use code of 16 Crockford base32 characters (80 bits) that allows sign up while `auth.signup_mode = "invite"`.

## Social graph and content

## Follow
A directed edge from follower to followee. For a private followee it exists only after approval.

## Follow request
A pending follow of a private user, waiting for the followee's approval.

## Block
A directed edge that makes the two users invisible to each other in both directions, removes follows both ways, and denies messaging. The blocked user is not told.

## Mute
A directed edge that removes the muted user's posts and stories from the muter's feeds and story tray. Nothing else changes.

## Hidden set
For one viewer, the user ids whose content the viewer must not be served: users the viewer blocked, users who blocked the viewer, and users the viewer muted.

## Post
A published unit of content by one author, with a kind, a caption and one or more media assets.
Kinds: `photo` (1 to 10 images), `video` (one video of at most 60 s), `reel` (one vertical video of at most 60 s, shown on the reels surface), `story` (one image or one video, expiring 24 h after publishing).
States: `processing`, `published`, `removed`, `deleted`, `failed`.
Identified by: `posts.id` (creation order). Feeds order by its feed id.

## Feed id
An Id assigned to a post at the moment it is published. Feeds and cursors order by it, so a post that waited for its video appears at the top when it is published.

## Photo post, video post
A post of kind `photo` or `video`. "Photo" alone means the image, never the post.

## Reel
A post of kind `reel`.

## Story
A post of kind `story`, visible until its `expires_at`, then removed by a job.

## Story tray
The row of followees who have at least one unexpired, non-restricted story, newest first.

## Mutual follower
A user who follows another and is followed back by them, both follows accepted. A pending follow request is no follow.

## Note
A short text status of 1 to 60 characters that an account leaves for its mutual followers. One per account, replaced by the next, gone 24 hours after it is posted. Its text is stored in plain text like a caption, and it is no post: it has no media, no comments, no counter and no place in a feed. A like of a note is seen by its author alone.
## Instant
A photo taken with the camera at the moment of sending and sent to the author's mutual followers, who each open it once within 24 hours. It is not a post: it has no feed place, no likes, no comments and no public address. The server stores its photo and can read it. The author keeps it in their archive, Your instants, for `instants.archive_days`.

## Open (of an instant)
The recorded act of a recipient viewing an instant. The server writes the open before it returns the photo, once for each recipient, and never returns the photo again.

## Caption
The text of a post, at most 2,200 characters.

## Like
A user's single positive mark on a post. Comments cannot be liked.

## Comment
A text reply by a user on a post, at most 2,200 characters. Comments are flat.

## Counter
The like, comment, view and completion totals of a post, kept in memory and flushed to `post_counters` every second.

## Notification
An entry in a user's in-app inbox: like, comment, follow, follow request, approved request, statement of reasons, or report decision.

## Not interested
A user's signal that a post should not be shown to them again.

## Media

## Upload
The transfer of one file from the browser to the server, resumable by offset, under a purpose.
Identified by: `uploads.id`.

## Upload purpose
Why a file is uploaded, which decides its checks: `post_image`, `post_video`, `reel_video`, `story_video`, `avatar`, `chat_attachment`, `history_archive`, `backup`.

## Quota
A per user limit on upload bytes: 2 GiB a UTC day declared, and 20 GiB stored.

## Media asset
One image or one video owned by a user, created from a completed upload with a media purpose.
Not: a blob, a rendition, a post.

## Media state
`uploaded`, `processing`, `ready`, `failed`, `deleted`. A deterministic failure is final at once. A timeout is retried once and an internal error up to 8 times before `failed`. Reaching `ready` or `failed` always enqueues settling.

## Settling
The job that publishes or fails the posts waiting on a media asset, enqueued in the same transaction that finished the asset.

## Rendition
One output file the server produced from a media asset for delivery: an image width, a poster frame, an HLS playlist or segment.
Identified by: `(media_id, name)`, for example `img_1080`, `hls/720/seg_00003.m4s`.

## Blob
One immutable file in the blob store, addressed by its blob key and an extension. Renditions, chat attachment ciphertexts, history archives, backups and exports are blobs.

## Blob key
The 32 byte HMAC-SHA256 of a blob's bytes under the server's blob key secret, written as 64 lowercase hex characters.
Not: a plain content hash.

## Content hash
The SHA-256 of an uploaded original file, kept to block re-uploads of removed content.

## Evidence hold
A record that keeps the blobs of removed content past garbage collection until a date, for an authority.

## Ladder
The list of video renditions produced for a video: resolution, bitrate and codec per rung.

## ThumbHash
The small placeholder code stored with each image and video poster.

## Media worker
The sandboxed child process `snd media-worker` that decodes and encodes images, together with the sandboxed `ffmpeg` and `ffprobe` children that handle video. Decoders run only in these.

## Feeds and ranking

## Surface
Where posts are shown: `home`, `reels`, `profile`, `stories`.

## Feed
The ordered list of posts the server returns to one viewer for one surface and one feed mode, page by page.
Not: a timeline.

## Feed mode
How a feed is ordered and what is logged about the viewer:
- `ranked` (home and reels; the default for adults): in stage 1, ordered by the decayed popularity score, and logged with the viewer id and the features at serving time.
- `chronological` (home): newest first by feed id.
- `popular` (reels): public reels by decayed popularity.

## Non-profiled mode
`chronological` or `popular`. Their log rows hold no viewer id, no features, and no key that links back to the viewer. These are the defaults for minors.

## Profiled log
The impressions, view events and engagement events stored with a viewer id because they came from a `ranked` page.

## Feature vector
The `FEATURES_V1` numbers computed for an impression in `ranked` mode at serving time.

## Timeline
The in-memory, capped list of candidate posts for one viewer's home feed, filled by fan-out and rebuilt from PostgreSQL when missing.
Not: a feed.

## Fan-out
Inserting a newly published post into the timelines of the author's followers.

## Big author
An author with more followers than `feed.fanout_follower_threshold`. Their posts are not fanned out; they are merged at read time.

## Candidate
A post considered for a feed before filtering and ordering.

## Score
The number a feed mode assigns to a candidate to order it.

## Impression
A server-side record that a post was returned at a position in a feed page.

## View event
A client report of what happened to an impression: dwell time, watch time, completion.

## Engagement event
An action on a post or author: like, unlike, comment, follow, not interested, report, profile open, share. Save is reserved for a later save feature. The event log stores only a like, comment, not interested, share or save that a page profiled for the viewer produced; follow, profile open, report and unlike are never stored in it (DECISIONS Revision 27).

## Request id
16 random bytes identifying one feed page, joining its impressions to its view events.

## Value model
In stage 2, the configured weighted sum of predicted event probabilities that produces the ranked score.

## Stage
A step of the ranking plan. Stage 1 runs the three modes with the stage 1 score and full profiled logging. Stage 2 adds retrieval and a learned ranker with a value model.

## Chat

## Conversation
A chat between two or more users, backed by exactly one MLS group. A direct conversation has exactly two users and is unique per pair. A group conversation has 2 to 64 members and one admin.
Not: an MLS group, a "room", a "thread" or a "channel".
Identified by: `conversations.id`; the MLS group by `group_id`.

## Member
A user in a conversation, with state `requested`, `accepted`, `left`, `declined` or `removed`.

## Conversation admin
The member of a group who may remove other members: the creator, or the earliest joined accepted member after the creator leaves.

## Message request
A conversation in which the viewer's member state is `requested`. The viewer's devices receive it, and it is shown apart until the viewer accepts or declines it. Mutual followers never see one.

## Device
One installation of the client (one browser profile) registered by a user with an Ed25519 signature key. It is `pending` until its device certificate is accepted, then `active`, then possibly `revoked`. In MLS terms a device is a client and holds one leaf per MLS group. At most 8 per user.
Not: a session.

## Security code
60 digits computed from the identity keys that the two users' leaves in an MLS group chain to through their device certificates. Two users compare it in person.

## MLS group
The cryptographic group state shared by the devices of a conversation's members.

## Epoch
The MLS group's version number. Every accepted commit increases it by one.

## Key package
A one-time MLS object a device publishes so others can add it to a group. The last-resort key package is reused when the one-time stock is empty, and is never deleted by age.

## Welcome
The MLS message that lets a device join a group at the epoch created by the commit that added it.

## Proposal
An MLS handshake message suggesting a change.

## Commit
An MLS handshake message that applies proposals and moves the group to the next epoch.

## Handshake message
A proposal or a commit.

## Message
An MLS application message carrying user content. On the server it is ciphertext.

## Envelope
The server's wrapper around one stored handshake or message: conversation, sequence number, sender device, content type, epoch, declared changes and the MLS bytes.

## Pending add
A certified device of a member that no commit has added to the MLS group yet. One member device claims it for 60 s and commits the Add.

## Pending removal
A device that must leave an MLS group (revoked, member left, declined or removed). While any exists, the conversation accepts no application message.

## Rejoin
Re-adding a device that can no longer process its group: a member device removes the old leaf and adds a fresh key package in one commit.

## Hub
The in-process registry of open WebSocket connections that pushes frames to devices. Not a source of truth.

## Sequence number
The per-conversation integer the server assigns to every accepted message, proposal and commit. It defines the one order all devices process.

## Ack
A device telling the server it has stored all messages of a conversation up to a sequence number. Only the device's owner can ack for it.

## Attachment
A file sent in a conversation: image, video, voice note or other. It is encrypted on the device with a fresh key, and the server stores only the ciphertext blob, for 30 days.

## Voice note
An audio attachment recorded in the client.

## Link secret
32 random bytes shown by a new device as a QR code and scanned by an existing device of the same user. It encrypts one link archive.

## History archive
An encrypted file of past messages. The link archive also carries the identity seed; a backup never does.

## History transfer
Sending a link archive from an existing device to a new device of the same user.

## Backup
The single most recent history archive of a user, encrypted under a key derived from the recovery key, written only by the backup device.

## Backup device
The one device of a user allowed to write the backup.

## Presence
Whether a user has at least one connected device, shown only to members of accepted conversations they share, and only when the user's `show_activity` setting is on.

## Safety and law

## Report
Any item in the moderation intake about a post, comment, user or message. Its source is `user_report` (a signed-in user, in app) or `notice` (anyone, through the public form required by DSA Article 16). A notice whose URL cannot be mapped has target type `unknown` until a moderator maps it.

## Notice
A report with source `notice`.

## Notice status token
32 random bytes in the fragment of a notice's status link. It lets the submitter read the decision without email. The server stores only its SHA-256.

## Moderation action
A decision by a moderator on a target: `remove`, `restrict`, `suspend_user` or `dismiss`.

## Restriction
Any moderation action other than `dismiss`. `restrict` itself means:
- on a post: off ranked, popular, reels and tray surfaces, still on the profile and for existing followers who open it
- on a user: all their posts restricted, and no new message requests from them

## Statement of reasons
The record sent to the affected user for every restriction: facts, ground (illegal content or terms), the legal provision or terms clause, whether automation was used, and redress options (DSA Article 17).

## Audit log
The append-only, hash-chained table of security and moderation relevant events.

## Blocked hash
A content hash of removed content that new uploads are checked against.

## Data export
A tar archive of a user's data, produced by a job, downloadable for 7 days.

## Deletion
Removal of a user: hidden and signed out at once, and purged after the 30 day grace period unless cancelled.

## Retained column
A column that keeps a purged user's numeric id for its retention period by design (`DESIGN.md` 6.2).

## Machinery

## Id
A 64 bit time-ordered identifier: 41 bits of milliseconds since 2026-01-01T00:00:00Z, 10 bits of node and 12 bits of sequence. It is serialised in JSON as a decimal string.

## Job
A durable unit of background work in the `jobs` table, run at least once.

## Lease
A job's time-bound ownership by a runner, with a fencing token.

## Fencing token
The `lease_token` a runner must present to complete or renew a job. A stale token is refused.

## Outbox
The pattern of inserting a job in the same transaction as the domain write that requires it.

## Social event
An in-process message broadcast after a social write commits, consumed by in-memory structures and the event log. Lossy by design; consumers rebuild from PostgreSQL.

## Sandbox
The Landlock ruleset, seccomp filter and rlimits applied to every media child process on Linux. On Windows there is none, and the level is reported as weak.

## Banned synonyms

| Banned word | Meaning it must not carry | Use instead | Where the ban applies |
|---|---|---|---|
| tweet, status, toot, entry, item | a post | post | everywhere |
| photo | the post | photo post | everywhere |
| wall, stream, home timeline | the feed | feed | everywhere |
| timeline | what the client receives | feed | everywhere |
| chat, room, thread, channel, DM thread | one conversation | conversation | everywhere; "chat" stays as the feature's name |
| account | the user record | user | API, database, document prose; user facing text says "your account", the one exception, because "delete your user" is not English |
| client | a device | device | everywhere except MLS internals, where "client" is the RFC 9420 term |
| session | a device | device | everywhere |
| reply | a comment on a post | comment | everywhere |
| favourite, heart | a like | like | API, database, prose; the UI may draw a heart icon |
| unfriend, friend | follow relations | unfollow, follow | everywhere |
| ban | a suspension | suspend_user, suspension | everywhere |
| flag, complaint | a report | report | everywhere |
| file, object, asset | stored bytes in the blob store | blob | API, database, prose; "file" stays for files on disk and in the browser |
| image, version, variant | a produced file | rendition | API fields and prose; "image" stays as a media asset kind |
| recovery phrase, seed | the recovery key | recovery key | everywhere; "identity seed" is its own term |
| backup code | a recovery code | recovery code | everywhere |
| feed algorithm | a feed mode | feed mode | user facing text and prose |
| E2EE guaranteed, military grade, Signal level, audited | encryption claims | the wording of THREAT-MODEL.md section 7.1 | user facing text |
