# Product requirements

Revision 3. The product name lives in `product.toml` only, so this document calls it "the product". Terms follow `CONTEXT.md`. Statements about other products, laws and standards come from research done before the design, and their sources are not kept in this repository. A number marked "design choice" is ours and can be changed by a later decision record. Every other number carries its source.

## 0. The customer sentence

For people who want to share photos, videos, stories and reels with the people they follow, and talk to them privately, the product is a fast photo and video network where the user picks how the feed is ordered, with plain chronological as a first class choice rather than a hidden setting. Conversations are end-to-end encrypted on every device the user approves. It runs on the web first, and its source is open under AGPL-3.0.

## 1. Problem

What is true today, with the evidence we have:

- Instagram direct messages are no longer end-to-end encrypted. Meta [removed the opt-in option on 2026-05-08](https://macrumors.com/2026/05/08/instagram-end-to-end-encryption/) and may now access message content.
- Only very large platforms are legally required to offer a recommender option not based on profiling (DSA Article 38, 45 million monthly EU users).
- The open source alternatives with matching features, Pixelfed and Loops, are PHP and federated. Loops is still beta, and neither publishes a performance number.

The evidence of demand is thin: no interviews, no waitlist, no funnel. That is a finding, and it is why section 7 names the value risk as the riskiest assumption and tests it before public promotion.

## 2. Who it is for

The primary segment is adults and 16 to 17 year olds in Europe and Switzerland who already share photos and short videos with friends, follow tens to a few hundred people, and care whether their messages are private and whether a model orders their feed.

The job they hire the product for: "keep up with the people I chose to follow, in an order I control, and talk to them without the platform reading it".

Not served in the first public version: creators who need reach to strangers, businesses, and children under 16.

## 3. Appetite and no-gos

Appetite: the eight milestones (0 to 7) of the first version, built by a small team. If the plan slips, scope moves to the later list in section 9. The bar in `PERFORMANCE.md` and `THREAT-MODEL.md` does not move.

No-gos, each something a reasonable engineer would otherwise build:

- No federation, no ActivityPub, no import from other networks.
- No native mobile app. The installable web app is the only client.
- No advertising, no analytics or tracking third parties.
- No email: no email sign up, no email password reset, no email notifications.
- No Web Push notifications.
- No learned ranker unless an operator turns one on. The ranked mode uses the stage 1 score (`DESIGN.md` 4.7.3). An optional learned second stage exists (`DESIGN.md` 4.8.5, `[rank]` in `deploy/config.example.toml`); it is off by default (`rank.enabled = false`) and the plain feeds never depend on it.
- No explore page, no hashtags, no full text search of captions. User search is by username prefix.
- No audio library or music on reels, no filters, no crop, no trim. The client uploads what was picked or recorded.
- No live video, no voice or video calls.
- No story viewer lists, no story replies outside chat, no close friends list.
- No likes on comments, no replies to comments.
- No AVIF or JPEG XL renditions; images are JPEG.
- No external object storage, and no CDN at launch (the CDN is the first scale action, `DESIGN.md` 3.8).
- No paid features, no payments.
- No server-side scanning of encrypted messages.

## 4. Requirements

MUST is a launch blocker, SHOULD is expected unless the reason is recorded here, and MAY is permission. Each requirement names its test seam:

- `HTTP`: an integration test through the `sn-api` router against a real PostgreSQL.
- `UNIT`: a test inside the owning crate with no external service.
- `WASM`: a test of the `sn-mls` crate, natively and in headless Chrome and Firefox.
- `WEB`: a vitest test in `web/`.
- `MEDIA`: a test that needs FFmpeg on PATH.

### Users and identity

- R1. A visitor MUST be able to sign up with a passkey, giving a username and birth month, and be signed in on success. Seam: HTTP.
- R2. A visitor MUST be able to sign up with a username and a password of 12 to 128 bytes (design choice) instead of a passkey. Seam: HTTP.
- R3. Sign up MUST be refused with `under_minimum_age` when the stated birth month makes the visitor younger than the minimum age, 16 by default and set by the operator within 13 to 21 (the maintainers' decision for the default, pending lawyer question 3). The server MUST NOT store the birth month, only the `adult_from` date. Seam: HTTP.
- R4. A minor MUST:
  - be private by default
  - have `show_activity` off by default
  - not be offered the ranked mode
  - not receive messages from users they do not follow
  - be in a group only with members they follow

  Seam: HTTP.
- R5. Passwords MUST be hashed with Argon2id m=19456 KiB, t=2, p=1. Seam: UNIT.
- R6. Sign up MUST create the chat identity in the same request as the user, and MUST show a recovery kit once: ten recovery codes of 12 characters, and the recovery key. The client MUST check that the user can read 4 characters of the recovery key back, and the kit MUST say that the codes are as sensitive as the password. One recovery code plus a new password MUST restore access to the user, MUST end every other session, and MUST show a security banner on the user's other devices. Seam: HTTP and WEB.
- R7. A user MUST be able to add, list and remove passkeys (but never the last sign in factor), change the password, regenerate recovery codes, list sessions and end any session. A password change MUST end the other sessions. Every credential, identity and device change MUST appear as a security event on every device of the user. Seam: HTTP.
- R8. Sessions MUST rotate their token after 24 hours of use and expire after 30 days idle or 90 days absolute (design choice). Two requests at rotation time MUST both succeed. Seam: HTTP.
- R9. While `auth.signup_mode = "invite"`, sign up MUST require a valid unused invite code. Seam: HTTP.
- R10. Adding a passkey, changing the password, regenerating recovery codes and deleting the user MUST need step up: the password, or a passkey assertion on that session within the last 10 minutes (design choice). Resetting the chat identity MUST need step up and also either a session older than 24 hours or a recovery code (the maintainers' ruling), and MUST be told to every device of the user and to every contact. Seam: HTTP.

### Profiles, follows, privacy

- R11. A user MUST be able to set display name, bio and avatar, and switch between public and private. Seam: HTTP.
- R12. Following a public user MUST take effect at once. Following a private user MUST create a follow request the target can approve or decline. Seam: HTTP.
- R13. Blocking MUST remove follows in both directions, and make each user's profile, posts, stories, comments, devices and message permission answer `not_found` to the other. Seam: HTTP.
- R14. Muting MUST remove the muted user's posts and stories from the muter's feeds and story tray, and change nothing else. Seam: HTTP.
- R15. Username prefix search MUST return at most 20 users, excluding users in a block with the searcher in either direction; a mute changes nothing in search. Seam: HTTP.

### Posts, stories, reels

- R16. A user MUST be able to publish a photo post of 1 to 10 images with a caption of at most 2,200 characters (design choice). Seam: HTTP.
- R17. A user MUST be able to publish a video post or a vertical reel of at most 60 s and 512 MiB (design choices). A video that breaks a limit MUST fail with the one failure code the media check gives. Seam: MEDIA.
- R18. A user MUST be able to publish a story of one image or one video. It MUST stop being served 24 hours after publishing (design choice), and the expiry job MUST delete it within one hour after that. Seam: HTTP.
- R19. The client MUST let the user take a photo and record a video with the camera, as well as pick files. Seam: WEB.
- R20. Uploaded images MUST be re-encoded so that no metadata from the original (EXIF, GPS) reaches any rendition. Seam: UNIT.
- R21. A post with a video MUST stay invisible to others until its media is `ready`, MUST show its author a processing state, and MUST appear at the top of followers' feeds when it is published. A post whose media fails MUST become `failed`, with the failure code shown to its author. Seam: MEDIA.
- R22. Users MUST be able to like and unlike, comment, and delete their own comments. Post authors MUST be able to delete any comment on their posts. Users MUST be able to share a post's link through the browser's share sheet or by copying it, and the share is recorded as an engagement. Seam: HTTP.
- R23. Like and comment counts on screen MUST update without reload within 3 s (design choice) while the post is visible. Seam: HTTP (SSE).
- R24. Deleting a post MUST make it answer `not_found` at once, and MUST remove its renditions from disk within 24 hours when no other post references the same blob and no evidence hold applies. Seam: HTTP.
- R25. Each user MUST have a daily upload quota of 2 GiB and a stored total of 20 GiB (design choices), and see their usage. Seam: HTTP.

### Instants

An instant is a casual photo taken with the camera at the moment of sending and sent to the people who follow the author and whom the author follows back. Each of them opens it once.

- R54. A user MUST be able to send an instant: one photo taken with the in-app camera at the moment of sending, with an optional caption of at most 100 characters as a person counts them and no control or direction override character. The client offers no gallery, no filter and no editing. The server cannot see where a photo came from, so "camera only" is a rule of the client. Seam: HTTP, WEB.
- R55. An instant MUST be visible only to the author's mutual followers (both follow each other and both follows are accepted), checked at each read. A block either way, a mute of the author by the viewer, an account that is suspended, restricted or pending deletion on either side, or the viewer's setting Hide Instants MUST hide it. Every refusal MUST be the one answer that a missing instant gets. Seam: HTTP.
- R56. Opening MUST be an explicit action that the server records before it returns the photo. After that no request can fetch the photo, its thumbnail or an address for it again, for the same viewer or any other. An instant MUST NOT show a real thumbnail or a content hash before it is opened. A failed download after the record still counts as opened. Two sessions of one viewer opening at once MUST get the photo once between them. Seam: HTTP.
- R57. An unopened instant MUST be openable for 24 hours from sending and then be gone for every recipient. The author MUST be able to unsend at any time; a recipient who has not opened it never can. Seam: HTTP.
- R58. The author MUST have an archive, Your instants, for `instants.archive_days` days (1 to 365, default 365, published in `GET /meta`), showing who opened each instant and when and who reacted. The author MUST be able to delete any archived instant at once. A job MUST delete archived instants and their photos within one hour after that time. Seam: HTTP.
- R59. After opening, a recipient MUST be able to react with one of six reactions, seen only by the author, or reply. A reply MUST be an ordinary end to end encrypted chat message with the quoted line "Replied to your instant" and no image, and MUST be hidden when chat is off. Seam: WEB.
- R60. A user MUST be able to send at most 30 instants in 24 hours; the 429 answer MUST say so with a Retry-After. Deleting from the archive MUST NOT give the room back. Seam: HTTP.
- R61. The screens MUST say before the first send, and in the help text: "People who open this can still capture their screen." and "Instants are not end to end encrypted. Your mutual followers can each open this once within 24 hours." The viewer hides the photo while the page is out of view and disables the context menu and dragging as a courtesy; the product MUST NOT claim that screenshots are blocked. Seam: WEB.
- R62. A recipient who opened an instant MUST be able to report it. The report MUST place the evidence hold on the photo, so moderation can see it although the reporter cannot, and a moderator's removal MUST produce a statement of reasons as for a post. Seam: HTTP.
- R63. The export MUST include the author's archived instants (photos, captions, who opened, reactions received) and the list of instants the account opened (author and time, no photo). Erasing an account MUST delete its instants, their photos, and every open and reaction. A pending deletion MUST hide everything at once. Seam: HTTP.
- R64. Nothing ranks or recommends instants, minors included, and a new instant sends no notification beyond the unopened count on the Instants entry. Seam: HTTP.

### Feeds

- R26. Home MUST offer `ranked` and `chronological`, and reels MUST offer `ranked` and `popular`. `ranked` is the default for adults (the maintainers' ruling); `chronological` and `popular` are the defaults for minors (ADR-46). The switch MUST be visible on the feed itself, and the first time an adult opens the feed a plain explanation MUST say what `ranked` uses and logs and how to switch. The user MUST be able to set the default and switch at any time. Seam: HTTP and WEB.
- R27. No feed mode of the first public version MAY order posts by the viewer's past behaviour. The ranked mode MUST log every impression with the viewer id and the features at serving time, for future training. The non-profiled modes (`chronological`, `popular`) MUST store no viewer id, no features and no key that links back to the viewer. Seam: HTTP.
- R28. Feeds MUST never contain posts of users in the viewer's hidden set, private users the viewer does not follow, expired stories, restricted posts on ranked, popular and reels surfaces, or posts the viewer marked not interested. Seam: HTTP.
- R29. The terms MUST explain in plain words what each feed mode uses and logs, and how to switch. Seam: WEB.

### Chat

- R30. A user MUST be able to start a direct conversation with anyone not blocked who may receive messages, and a group conversation of up to 64 members (design choice, subject to `max_group_build`, `DESIGN.md` 4.10.10). Mutual followers go straight to the conversation. Anyone else's first message MUST arrive as a message request, which the recipient accepts or declines without the sender being told of a decline. Seam: HTTP.
- R31. Message content, attachments and voice notes MUST be encrypted on the device with MLS (RFC 9420) through OpenMLS before leaving it, and the server MUST store only ciphertext. Seam: WASM and HTTP.
- R32. Each device MUST be its own MLS client. A user MUST be able to have up to 8 devices (design choice; [Wire's MLS release was tested](https://wire.com/en/blog/wire-mls-is-now-generally-available) with 8 devices per member; subject to `max_group_build`). Seam: WASM.
- R33. A new device MUST join conversations only after another device of the same user approves it by scanning a QR code, or after the user enters the recovery key on it. Members' devices MUST refuse to add a device without an unexpired certificate under the identity key they pinned. Revoking a device MUST rotate the identity before any further device of that user can be added. Seam: WASM and HTTP.
- R34. A new device MUST receive past messages only from such a QR transfer, or from a backup unlocked with the recovery key. Backups MUST be off until the user turns them on. Before they are turned on, the app MUST say that losing every device and the recovery key loses chat history, and that attachments older than 30 days are not restored. Seam: WEB.
- R35. Every device MUST receive every message of its conversations at least once, in the server's sequence order, from the point it was added, provided it connects at least once in 30 days. A device that misses messages MUST be told the missed range and MUST be re-added automatically through the rejoin flow. Seam: HTTP.
- R36. Before the first message is sent, the chat screen MUST show the statement of `THREAT-MODEL.md` section 7.1. Seam: WEB.
- R37. A user MUST be able to see each member's security code (computed from the group's leaf credentials) and their own device list. The app MUST warn when a member's identity changes, and MUST not add that member's new devices until the user confirms. Seam: WEB and WASM.
- R38. Voice notes MUST be recordable in the client and sent as encrypted attachments. Seam: WEB.
- R39. A member removed from a group, a declined request, a revoked device and a member who left MUST not be able to decrypt any message sent after the server recorded the change. Seam: HTTP and WASM.

### Safety and law

- R40. Anyone, signed in or not, MUST be able to submit a notice about any post, comment or user through a public form (DSA Article 16). The notice MUST receive a receipt with a status link that later shows the decision, without email. Seam: HTTP.
- R41. Signed-in users MUST be able to report posts, comments, users and messages. A message report MUST carry the plaintext the reporter's device decrypted and the message's position, sent only by the reporter. Reporters MUST receive a notification with the decision. Seam: HTTP.
- R42. Moderators MUST see a queue of open reports and act with `remove`, `restrict`, `suspend_user` or `dismiss`, as defined in `DESIGN.md` 4.4.3. Seam: HTTP.
- R43. Every restriction MUST produce a statement of reasons delivered to the affected user's notification inbox (DSA Article 17). Seam: HTTP.
- R44. Every moderation action, role change, sign in, credential change, identity change, device change, export and deletion MUST be written to the audit log, and a chain check MUST detect any changed or removed row. Seam: HTTP.
- R45. Content removed as infringing or illegal MUST have its content hash added to the blocked hash list, and an upload with a blocked content hash MUST be refused (Swiss Copyright Act Art. 39d). Seam: HTTP.
- R46. A moderator MUST be able to preserve the files of removed content so that they survive garbage collection for 90 days (design choice, pending lawyer question 2). Seam: HTTP.
- R47. The rate limits of `DESIGN.md` 4.12 MUST apply, and MUST answer `rate_limited` with `Retry-After`. Seam: HTTP.
- R48. A user MUST be able to request a data export and download it within 24 hours (design choice). The export MUST contain profile, posts with their largest renditions, comments, likes, follows, blocks, mutes, devices, reports made, statements of reasons received, and sessions. Seam: HTTP.
- R49. A user MUST be able to delete their user, with step up. It MUST be hidden at once and purged after 30 days (design choice) unless cancelled. Seam: HTTP.
- R50. The site MUST publish an imprint, terms, privacy notice and the two contact points (DSA Articles 11 and 12) before sign up opens. Seam: WEB.

### Platform

- R51. The client MUST install as a PWA and work on current Chrome and Firefox on desktop and on Android. Safari on macOS and iOS MUST pass the maintainers' manual check before launch (section 7). Seam: WEB, plus the browser matrix of milestone 7.
- R52. Every page MUST link the source of the running version (AGPL-3.0 section 13). Seam: WEB.
- R53. Every performance target in `PERFORMANCE.md` marked launch MUST be met and published with its command. Seam: `sn-bench`.

### Notes

- R65. A user MUST be able to leave a note: a short text status of 1 to 60 characters as a person counts them (design choice), text and emoji only, with no link made clickable, no media and no mention. The ends are trimmed. A note of only white space or invisible characters, or holding a control character or a character that reorders text, MUST be refused. An account holds one note at a time: a new note replaces the old one and the likes of it, and its author MUST be able to delete it at any time. Seam: HTTP.
- R66. A note MUST stop being served 24 hours after it is posted (design choice), and the expiry job MUST delete it within one hour after that. Seam: HTTP.
- R67. A note MUST be readable only by accounts that follow its author and are followed back by them, both follows accepted, at the time of reading. A block either way, a mute of the author by the reader, and an author or reader who is suspended, restricted or pending deletion hide it. A reader who may not read a note MUST get the answer a missing note gets. Seam: HTTP.
- R68. A reader MUST be able to like and unlike a note once. Only its author MUST see who liked it and how many; no like count is public. Replying to a note MUST open the end to end encrypted direct chat with its author with a quoted line of the note above the first message. The reply is an ordinary message, so the server never reads it or the quote. A new note and a like create no notification. Seam: HTTP, WEB.
- R69. The text of a note is not end to end encrypted: the server stores it in plain text like a caption, and the client MUST say so in one sentence where a note is written, with who sees it and for how long, and that a moderator can read it when it is reported. A note MUST be reportable through the report flow, a moderator MUST be able to remove one, and a removal MUST produce the statement of reasons that the removal of a post produces. An account MUST be able to post a burst of 10 notes and then one more every 6 minutes (design choice), and the refusal MUST give the wait and state no rate. Seam: HTTP, WEB.
- R70. The export archive MUST hold the author's note, expired or not while it is still stored, and the likes they gave. Erasing an account MUST delete its note and its likes, and an account pending deletion hides its note at once. Accounts under 18 get the same rules, and nothing ranks or recommends a note. A user MUST be able to hide other people's notes with the setting "Hide notes", which keeps their own note. Seam: HTTP, WEB.

## 5. Success metrics

The product has no users, so no metric has a baseline. Following the rule "no baseline, no target", each metric below is instrumented before launch, and its baseline is measured over the first 14 days of the closed beta (section 8). The maintainers write the targets into this section at the end of that window. Engineering targets live in `PERFORMANCE.md`.

| Kind | Metric | Event and source | Baseline | Target |
|---|---|---|---|---|
| Goal | Weekly posting rate: users who published at least one post or story in the week, divided by weekly active users | `posts.published_at`, `sessions.last_seen_at`; server | beta days 1 to 14 | set on beta day 14 |
| Goal | Week 4 retention of each weekly sign up cohort | `users.created_at`, `sessions.last_seen_at`; server | beta | set on beta day 14 |
| Goal | Share of active users who sent a chat message in the week | `chat_messages.sender_device_id` joined to devices; server | beta | set on beta day 14 |
| Counter | Reports per 1,000 published posts, and blocks per 1,000 follows | `reports`, `blocks`, `follows`; server | beta | must not rise while the goal metrics rise |
| Counter | Share of feed impressions served in non-profiled modes | `feed_totals.impressions` over that plus the `feed_impressions` rows of the same hours (DESIGN 4.8.2); server. A totals cell is written only when at least 5 distinct users contributed to it within its hour, else it is dropped and counted, as one cell, in `sn_events_dropped_total{reason="small_cell"}`, its only trace; written counts are rounded down to a multiple of 5; so the share undercounts, and a quiet instance records few or no non-profiled totals | beta | watched, no target: a drop after a default change means the default was pushed |
| Guardrail | Home feed p99 server latency, error rate of `/api/v1` | server metrics | `PERFORMANCE.md` | `PERFORMANCE.md` |
| Guardrail | Peak media egress against the 600 Mbit/s line | host network counters | measured at launch | below 600 Mbit/s, else the CDN step |
| Guardrail | Days until the media disk is full at the trailing 7 day rate | `blobs.byte_size` sum, disk free; server | measured at launch | never below 60 (design choice) |
| Guardrail | Moderation queue age, oldest open report | `reports.created_at`; server | beta | under 24 h (design choice) |

If the goal metrics are flat at the end of the beta, the product does not open public promotion. The maintainers then decide between a scope change and stopping, and writes the decision here.

## 6. Experience

The prototype is the web client itself, delivered at milestone 2 and grown at each milestone. Prose covers only the states a prototype does not show:

- **Empty home feed:** a username search box and the five most followed public users; never a ranked suggestion list.
- **Processing post:** the author sees it in their own grid with a processing badge; others see nothing.
- **Failed media:** the author sees the failure code, explained in words, and a delete button.
- **Offline:** the app shell loads from the service worker cache. Feeds show the last page from memory if the tab stayed open, otherwise a retry screen. Media is never cached by the service worker.
- **Camera or microphone permission denied:** the file picker stays available, and the error names the browser setting.
- **Chat on a browser without WebAssembly or IndexedDB, or on Safari if the launch check fails:** chat is disabled with a one line reason, and the rest of the product works.
- **Sign up on a browser without WebAssembly:** the sign up page shows a one line reason instead of the form, because the chat identity is created at sign up (ADR-49); signing in to an existing account still works.
- **Device not yet added to a conversation:** "waiting for another device of a member to add this device".
- **Identity changed:** a banner in each shared conversation, and adds of the member's new devices wait for confirmation.
- **Message request:** shown apart, with accept and decline, and no read state.
- **Quota reached:** the upload screen names the quota and when the daily one resets.
- **Under 18:** the privacy switch and the feed modes show the defaults and the reason.
- **Upload, create post and profile screens.** The sentences below are the current wording.
  - Choosing a photo: "Drag a photo here, or choose one. JPEG, PNG, WebP or HEIC." (on a touch screen: "Choose a photo or take one. JPEG, PNG, WebP or HEIC."), "Preparing the photo.", "Uploading, {n} percent", "You can write the caption while the photo uploads.", "Upload cancelled."
  - Uploaded: "Photo uploaded. Add a caption, then share it.", "Photo uploaded. It is still being processed: you can share it now, and the post appears when processing ends.", "The photo is processed and ready to share.", "Sharing the post."
  - The photo itself: "This photo could not be opened. Choose another one.", "This browser cannot open HEIC photos. Choose a JPEG, PNG or WebP copy of the photo instead.", "This file is not a photo the app can use. Choose a JPEG, PNG, WebP or HEIC photo.", "This photo has more than 50 megapixels. Choose a smaller one.", "This photo is still larger than 30 MiB after it was made smaller. Choose another one.", "This photo cannot be uploaded here."
  - The upload: "The upload kept failing. Check your connection and try again." (with Try again, which resumes the same upload, and Cancel upload), "The upload did not arrive whole. Choose the photo again." (only when the server lacks the bytes), "This upload expired before it finished. Choose the photo again.", "The uploaded photo is no longer available. Choose it again.", "The server cannot take uploads right now. Try again later.", "You have uploaded a lot in a short time, or several uploads are still being processed. Try again in {wait}.", "You have too many unfinished uploads. Finish them or wait for them to expire, then try again.", "This file cannot be uploaded, because it was removed from the service before."
  - Quotas: "You reached your daily upload limit of {limit}. It resets at midnight UTC, in {time}.", "Your photos and videos fill your storage limit of {limit}, so nothing more can be uploaded.", "Uploaded today: {a} of {b}.", "Stored: {a} of {b}."
  - Failed media, one per failure code: "The file is damaged.", "The file is too large.", "The server could not read this type of file.", for a photo "The photo has too many pixels.", "The photo is too small.", "The server could not read this photo.", and for a video "The video has too many pixels.", "The video is too small to show.", "The server could not read this video file.", "The file holds no video.", "The video is longer than 60 seconds." (the length is `media.max_video_duration_ms`, from `GET /meta`; with no figure published, "The video is too long."), "The video has too many frames per second to show.", "A reel must be a vertical video.", "Processing took too long.", "Processing was stopped.", "Processing failed on the server."
  - Text fields: "Use at most {max} characters; this has {n}.", "Remove the line break or tab at character {n}.", "Character {n} is an invisible formatting character that cannot be saved. Remove it.", "Character {n} cannot be saved. Remove it."
  - Too many unfinished posts (`POST /posts` answering 409 with `limit` `unpublished`, added): "You have 50 posts that are processing or failed. Delete the failed ones from your profile, then share again."
  - Profile photo: "Preview of your new profile photo", "The photo is taking longer than usual. Try again in a minute.", "This photo was not accepted as your profile photo. Choose another one.", "Your photo could not be processed." followed by the failure sentence
- **Account screens.** The sentences below are the current wording.
  - Sign up on a browser without WebAssembly: "Sign up needs WebAssembly to create your chat identity, and this browser does not run it; if you already signed up, you can still sign in."
  - Sign up: "Sign up", "After sign up you get a recovery kit to keep somewhere safe.", "The server could not be reached, so sign up cannot start. Check your connection and reload the page.", "Sign up is closed right now.", "Already signed up? Sign in", the hints "3 to 30 letters, digits, underscores or dots.", "At least 12 characters. A long phrase is easy to remember.", "Month and year only. You need to be at least {min_age} to sign up.", "The code you were given, with or without hyphens.", "Read the terms (opens in a new tab)"
  - Sign up errors: "Some fields need a change. Each one says what to fix.", "Enter a username.", "Use 3 to 30 letters, digits, underscores or dots.", "Enter a password.", "Use at least 12 characters.", "This password is too long.", "Choose the month and enter the year you were born.", "Enter a birth month from January 1900 to this month.", "Accept the terms to sign up.", "Enter your invite code.", "That username is taken. Choose another.", "You need to be at least {min_age} to sign up.", "This invite code is not valid or was already used.", "Sign up was refused. Reload the page and try again.", "Some details were not accepted. Check each field, reload the page if the terms changed, and try again.", "The encryption module could not be loaded, so your account was not created. Check your connection and try again.", "Your chat identity could not be created in this browser, so your account was not created. Reload the page and try again."
  - A sign up whose outcome is unknown: "We could not confirm your account, and it may already exist. Check your connection and press Try again within 10 minutes to complete it (the span is `auth.signup_resume_minutes`, from `GET /meta`; with none published, the words "within 10 minutes" are left out). If you leave or reload this page, it can no longer be completed and the username will show as taken." and, before leaving, "Your account may already exist and is not confirmed yet. If you leave, it can no longer be completed from this page and the username will show as taken. Leave anyway?"
  - Sign in and out: "You are signed in as {username}.", "Wrong username or password." (the same for an unknown username), "You cannot sign in with this account right now.", "Enter your username.", "Enter your password.", "New here? Sign up", "This ends your session on this browser. Your chat identity stays here for your next sign in."
  - Every screen: "The server could not read this request. Reload the page and try again.", "The server could not be reached. Check your connection and try again.", "Something went wrong. Try again in a moment.", "You are signed out. Sign in again.", "This request was refused. Reload the page and try again.", "Some details were not accepted. Check them and try again.", "Too many attempts. Try again in {n} seconds, {n} minutes, 1 hour, or more than an hour."
- **Feed, profile, search and notification screens.** The sentences below are the current wording.
  - Home feed: "Your feed is empty", "Follow people to see their posts here, newest first.", "Search by username", "Most followed", "Show my feed", "Show new posts", "Refresh", "Refreshing…", "New posts", "Load posts above", "Load more", "Loading…", "Try again", "You have reached the end of your feed.", and for screen readers "{n} more posts loaded.", "{n} new posts.", "No new posts."
  - Profile: "Only approved followers can see this user's posts.", "No posts yet.", "{n} posts", "{n} followers", "{n} following", "Edit profile", "Sign out", the tile badges "Processing" and "Failed", and a tile without a caption described as "Photo post" or "Video post"
  - Follow button: "Follow", "Following", "Requested", named for screen readers by the word shown and the username, such as "Following {username}", and "You cannot follow this user right now."
  - Lists of followers and following: "No followers yet.", "Not following anyone yet.", "This list shows the first 500 users."
  - Search: "Usernames are at most 30 characters.", "No users found.", "{n} users found."
  - Notifications: "{username} liked your post.", "{username} commented on your post.", "{username} started following you.", "{username} asked to follow you.", "{username} approved your follow request.", "We made a moderation decision about your content.", "Your report has a decision.", "No notifications yet.", "This list shows your 500 most recent notifications. Older ones are not shown."
  - Navigation: "Home", "Search", "New post", "Notifications", "Profile"; below 400 px of width the phone bar shows the five icons alone and these words stay their accessible names, and from 400 px it shows them in full; "Back" on every screen outside the bar
  - An image that does not load: "Photo unavailable" or "Video unavailable", named for screen readers by its own description, such as "Photo 2 of 3 unavailable"
  - A missing page: "Page not found", "There is nothing at this address.", "Go to the home page"
  - Image descriptions stay as built until the alt text field decision: a grid tile is described by its caption (at most 120 characters) or as "Photo post" or "Video post", and a photo in a post as "Photo", or "Photo {i} of {n}" in a carousel.
  - Local storage: "This browser could not keep your chat identity." followed by one of "This browser does not let the app store data, for example in a private window.", "This browser has no space left for the app.", "The chat identity stored in this browser cannot be read.", "A different chat identity is already stored in this browser for your account.", then "Your account is ready, and your recovery key restores the identity later, so saving the key matters even more."
  - Recovery kit: "Save these now. This kit is shown only once, and the app does not keep a copy.", "Each code sets a new password once, if you forget yours.", "It restores your chat identity on a new browser when no other device of yours can.", "Your recovery codes are as sensitive as your password: anyone with one of them and your username can set a new password." (R6's rule with THREAT-MODEL 7.3's fact), "Losing every device and the recovery key loses chat history." (section 7, word for word), "The kit is copied. Paste it somewhere safe, such as a password manager. Your clipboard keeps it until you copy something else.", "Copying did not work here. Download the kit or write it down instead.", "The kit is downloaded as recovery-kit.txt. Keep the file somewhere safe.", "Type the character of your recovery key at each place below. Letters can be in either case. This key has no letters I, L, O or U.", "Some characters do not match the key. Look at the key again and correct them.", "This key has no letters I, L, O or U. Look at the key again and correct the marked characters.", "I saved my kit, continue", "You have not confirmed that you saved your recovery kit, and it will not be shown again. Leave anyway?", "The recovery kit is no longer on screen. It is shown only once."
- **Phone fixes.** The sentence below is the current wording. The sign up heading and link above read "Sign up", so the link's word, its accessible name and the page heading agree.
  - Sign in on a device the browser reports offline: "You are offline. Signing in needs a connection.", under the heading on arrival, after the form when the connection goes on the page, and in the alert above the form when sign in is asked for offline, which sends nothing. A sign in that finds the server out of reach while the browser reports a connection gets the sentence of every screen, "The server could not be reached. Check your connection and try again."
- **Boot chain and unpublished tiles.** The sentences below are the current wording.
  - Own profile: the list of unpublished tiles named "Processing and failed posts", the Delete control of a failed tile named "Delete failed post: {description}", and before a delete "Delete this post? This cannot be undone."
  - The 409 sentence above shows on the new post page with its words "your profile" a link to the author's profile

## 7. Dependencies, risks and decisions

### Riskiest assumption

That a standalone network with no federation and no import can get a first group of people to post every week. If false, nothing else matters. Test: the closed beta of section 8, with the weekly posting rate as the deciding number, before any public promotion.

### Second riskiest assumption (feasibility)

That OpenMLS compiled to WebAssembly works in Chrome, Firefox and Safari at an acceptable size and speed. OpenMLS builds `wasm32-unknown-unknown` in CI but does not test it.

Test: the MLS spike of milestone 1 proves Chrome and Firefox headlessly, and compares mls-rs. Safari cannot be run in the automated test setup, so a manual check is a launch blocker below.

If Chrome or Firefox fail, chat is cut from the first public version. If only Safari fails, chat is disabled on Safari with the reason shown (section 6), and the rest of the product ships there.

### Decided by the maintainers

- Licence: AGPL-3.0 (ADR-29).
- Minimum age: 16 (ADR-22), pending lawyer question 3.
- A first direct message from a stranger arrives as a message request that the recipient accepts or declines; mutual followers go straight through (ADR-30).
- Losing every device and the recovery key loses chat history, and the app says so plainly (R34, ADR-14).

### Decided by the maintainers (revision 3 rulings)

- Adults default to the ranked mode, with a visible switch and a plain first-run explanation (R26, ADR-46). Where learned ranking is on (`rank.enabled`), the first-run explanation and the legal pages say that records of views and reactions are used to order the feed and are kept `rank.records_days` days, and the server does not use a model once its oldest file is that old, checking it on every ranked request.
- A call of a signed in tab that the server refuses with 401, when GET /me then confirms no session, sends the reader to sign in with "Your session ended. Sign in again to continue." shown as a status; a plain visit to sign in and a sign out show nothing.
- An identity reset requires step up by password or passkey within 10 minutes, and either a session older than `auth.identity_reset_session_hours` (24 by default, from `GET /meta`) or a recovery code; every device and every contact is told (R10, ADR-49).
- One group admin, the creator, passing to the earliest joined member, is enough (ADR-40).
- The stage 2 value model rewards completion, rewatch, share, comment and save, and penalises fast skip and not interested (follow from a post and report are not in the event log, DECISIONS Revision 27), with the weights in configuration (DESIGN 4.8.5). Save has no feature in the first public version, so its weight stays 0 until one exists.

### Launch blockers that the maintainers must resolve

Questions for a lawyer. Sign up does not open to strangers until each has a written answer in the runbook.

1. Which representative duties apply to the operator as an individual in Switzerland? Can one EU firm hold both the DSA Article 13 and the GDPR Article 27 roles? Does the operator qualify as a micro enterprise under Recommendation 2003/361?
2. For child sexual abuse material in public content and in encrypted messages reported to the operator: what exactly may be preserved, to whom must it be reported in Switzerland and in the hosting state, and does DSA Article 18 cover it?
3. What minimum age and lawful basis (consent or contract) work for the Member States users are expected from, with Swiss capacity rules for under 16s? Does a ranked feed, and its profiled log, for adults need consent?

Also blocking, owned by the maintainers:

- the written EU representatives
- the published imprint, terms and privacy notice, including the retained columns of `DESIGN.md` 6.2
- the processing register, the breach runbook and the host processing contract
- the child sexual abuse material runbook, with a named human on call
- Safari on macOS and iOS: open the spike page and the staging app on a Mac and an iPhone, run the chat flow, and record the result

### Open product questions

None is open before milestone 8. The weights of the value model are set in configuration by the maintainers at milestone 8, once the in-product gate (DESIGN 4.8.4) has data.

## 8. Rollout

1. Staging on the production machine class, seeded with synthetic data from `sn-bench seed`.
2. Closed beta: `auth.signup_mode = "invite"`, invite codes made with `snd admin create-invites`, at least 14 days, at most 200 users (design choice). All launch blockers of section 7 are resolved before the first invite goes to someone who is not a friend of the operator.
3. Open sign up: `auth.signup_mode = "open"`, with no promotion until the section 5 decision is written.

Kill switches live in the configuration file and apply on restart; start to ready is under 2 s (`PERFORMANCE.md` P11). They are `auth.signup_mode = "closed"`, `chat.enabled = false`, `media.video_enabled = false` and `feed.ranked_enabled = false`, which falls back to the non-profiled modes.

The signal that stops a rollout: any guardrail of section 5 breached for one hour, or any security test of `THREAT-MODEL.md` section 9 found failing in production code.

## 9. Non-goals, later list and known weaknesses

### Later list (named, not planned in the first public version)

1. Stage 2 ranking beyond its optional first version: the server already scans vectors exactly, with a gradient boosted ranker and a value model, and is off by default; an HNSW graph index stays later, gated on offline and in-product evidence.
2. AVIF image renditions behind an `avif` cargo feature, and AV1 video renditions for popular videos.
3. Web Push notifications, which on iOS need the app installed.
4. Email for recovery and notices.
5. A native mobile app.
6. An S3-compatible blob store (RustFS or SeaweedFS); the CDN, which is the first scale action rather than a later feature.
7. Perceptual matching (PDQ) for re-upload blocking.
8. An explore surface, hashtags, caption search.
9. Story viewer lists, close friends, saved posts (the save engagement and its value model weight wait for it).
10. Key transparency for identity keys.
11. Browser code integrity (WAICT) once a standard ships.
12. Voice and video calls.

### Known weaknesses

- The web client gets its code from the server on every load. A malicious or compromised server can ship code that reads messages, and nothing in browsers today prevents it. The product says so (R36), and the source is public to compare against.
- Identity keys are trusted on first use. A server that hands a user a false identity key before that user has seen the real one goes unnoticed until the security codes are compared.
- The server sees chat metadata: who talks to whom, when, how often, sizes and membership.
- Media URLs are capability links. Anyone who receives a link from a follower of a private user can open that file until the post is deleted.
- One machine is one fault domain. A machine failure is an outage until restore (`DESIGN.md` 6.3).
- Development machines on Windows run media decoders without a sandbox.
