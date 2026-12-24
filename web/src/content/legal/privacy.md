# Privacy notice

This notice says what this service keeps about you, why, who can see it, how long it stays and how to take it with you or have it erased. It is written from what the software does, and the software is open source, so you can check it. It is not legal advice. It was last changed on 22 December 2026.

## Who is responsible {#controller}

The operator of this instance decides why and how your data is used. The software cannot know who that is, so the operator's own details come from the server each time you open this page. When the server cannot be reached, the page shows the last answer this browser received:

{{operator}}

The block above also says where your data goes outside the European Economic Area, which providers handle it for the operator and which languages the operator answers in. Where data goes outside it, the operator names the safeguard used in the block, and the privacy contact sends you a copy of it on request. An operator established outside the European Union who offers this service to people in it must in most cases name a representative inside it, and the block shows that row when they do. Send your privacy requests to the contact above. If the block says the operator has not published their details, this instance is not ready for the public and you should not sign up.

## Why the service may use your data {#legal-bases}

{{legal-bases}}

Nothing here rests on your consent, so there is no consent to withdraw.

## What the service keeps and why {#collected}

- What you must give: to make an account you must give a username, a password or a passkey, your birth month and year, and, when sign up is by invitation, an invite code. Without them the service cannot create the account. Everything else, such as display name, bio and picture, is optional.
- Your account: your username, display name, bio, picture and settings, and a hash of your password. The service never keeps the password itself, and keeps your recovery codes only as hashes. It uses these to sign you in and show your profile. If you add a passkey, it keeps the credential id, the public key, the name you gave it, when you added it and when it was last used, and the rest of the passkey record that the sign in library keeps, such as its use counter. If you signed up with an invite code, it keeps which account used the code and when, until that account is erased, and keeps the code itself only as a hash.
- Your age: at sign up you give your birth month and year. If you are 18 or older, the service keeps only the fact that you are an adult. If you are under 18, it keeps the date you turn 18, which shows your birth month and year, until within a day after that date, and then keeps only the fact that you are an adult. A backup made before that day can still hold the date until the backup is replaced. The settings an account under 18 starts with stay until you change them.
- What you post: photos, videos, stories, captions and comments, and what you like, follow, block and mute, your follow requests, and the posts you marked as not interested. The service needs these to show them to the people you chose. Location and camera details are removed from your photos and videos, and the original files are not kept, only the versions the service shows.
- Notifications: what other people did that concerns you, such as a follow or a comment, so you can see it.
- Your sessions: for each place you are signed in, the time, the last time it was used and the name your browser gives itself. The application never stores your internet address. It is held in memory only to limit how fast one address can ask for things. The web server's error log can show it, for the time the retention section gives.
- [[records]] What you see and do in feeds: Where this instance offers Ranked, it is on by default for adults. While it is on, the service records each post shown to you, with your account and the details used to rank it, and what you then do with it. [The terms](/legal/terms#feed-modes) list those details and say how to switch. You can switch your feed to Newest first and your Reels to Popular at any time, which stops those records. In the other feed modes it keeps only hourly counts with no account in them.
- [[fallback]] What you see and do in feeds: Where this instance offers Ranked, it is on by default for adults. While no model is in use, Ranked keeps no records about you, only hourly counts with no account in them, as in the other feed modes. [The terms](/legal/terms#feed-modes) say how feeds work.
- [[stage2]] Learned ranking: on this instance Ranked orders your feed and your Reels with models trained on those records, and Reels also uses a profile made from the posts you watched to the end, liked, commented on or shared, which is one set of numbers for your account. A post you marked as not interested is kept out of the profile. The operator builds the models, the profile and the training files from the records. The retention section gives how long they stay. When you switch your feed to Newest first and your Reels to Popular, no new records about you are made, and the profile is not used, though it is made again from your existing records at each rebuild until those records are {{feed_record_days}} old.
- [[fallback]] Learned ranking: this instance is set up to rank with models trained on the records Ranked keeps while a model is in use and with a profile made from the posts you watched to the end, liked, commented on or shared, which is one set of numbers for your account. No model is in use now, so your feed shows the newest posts first and your Reels are ordered by likes, comments, completed views and age, and Ranked keeps no records about you. The operator builds the models, the profile and the training files from the records. The retention section gives how long they stay. When you switch your feed to Newest first and your Reels to Popular, no new records about you are made, and the profile is not used, though it is made again from your existing records at each rebuild until those records are {{feed_record_days}} old.
- Reports and moderation: when you report something, or a moderator acts on your account or posts, the service keeps the report, the decision and the statement of reasons sent to the person concerned. When a post is removed for breaking the rules, the service also keeps a fingerprint of the file, so the same file cannot be uploaded again. The fingerprint cannot be turned back into the picture, and it has no expiry date.
- Notices from visitors: if you send a public notice through the report form, you need no account, and the service keeps the web address you gave, your explanation and the category, and the name and email address you chose to give, for {{report_days}}. A notice has no account attached, so deleting an account never reaches it.
- A security log: your sign ins, a run of failed sign ins, password and passkey changes, device changes, data exports and deletion requests are written to a log, so that changes to your account can be traced. When a moderator acts, their own account number is written beside what they did.
- Devices and chats: the name and the public keys of each device you use for chats, and one time key packages that wait to be used by other people's devices.
- Housekeeping: counts of how much storage you use against your limits, a fingerprint of each file you upload, and the queue of background work, which keeps finished entries for {{job_row_days}}. The counts stay until your account is erased, and the fingerprints stay with the record of each file until then at the latest.

## Chats {#chats}

The messages and files in your chats are encrypted on your device before they leave it. The server stores and forwards only the encrypted form and cannot read it. The server does see who is in each chat and on which devices, which device sent each message and when, how big it was, who added, accepted, declined, left or was removed, the content type (application message, proposal or commit) and the epoch of each message, which devices each commit adds and removes, how far each device has read, and the size and time of attachments and backups. It sees typing and online signals only while they happen. So chats are private in content, not anonymous. This protection holds as long as the app code your browser receives is the published code, which is why the source is public.

The server keeps the secret part of your chat identity sealed under your recovery key, which you saved at sign up and which the server never has. When you link a new device, the server also holds that secret part sealed to the new device's key, for {{transfer_days}} or until the device fetches it; the file then leaves the server usually within {{file_removal}}. A chat backup is off until you turn it on. It is encrypted, so the server cannot open it. Your recovery key opens it, and so does the key kept by the device that writes it.

If you report a message in a chat, your device sends the readable text of that message to the moderators. Nothing else in the chat is shared that way.

## Notes {#notes}

A note is a short text status. The people who follow you and whom you follow can see it for {{note_hours}}. This section says what the service does with it.

- What a note holds: the text, which is at most {{note_characters}} as a person counts them, the time you posted it, the time it stops showing, and its likes, each with the account that liked it and the time. An account has one note at a time. A new note replaces the old one, and the likes of the old one go with it.
- Who sees it: the people who follow you and whom you follow, as long as neither of you has blocked the other, they have not muted you, and your account and theirs are active and not restricted. Only you see how many people liked your note and who they are. Everyone else sees only whether they liked it themselves. A like sends you no notification, and the service shows nobody who looked at a note. Nothing ranks or recommends a note.
- Not end to end encrypted: a note is stored on the server as plain text, like a caption. The operator and the people who run the server can read it, and so can a moderator when it is reported. A reply to a note is an ordinary chat message. It is encrypted on your device like any other message, the server cannot read it, and the line that quotes the note is part of it.
- Why and on what basis: to show your note to the people you chose and let them like it. The basis is the contract you enter when you accept the terms (Article 6(1)(b)), as for your posts, and the table of legal bases above lists it. The text a report keeps rests on the basis for reports and moderation in the table above.
- How long: a note stops showing {{note_hours}} after you post it, and the service deletes it, usually within {{note_purge}} after that. It is deleted at once when you replace it or delete it, and its likes go with it. While your account waits to be erased, your note is not shown.
- Reports: when someone reports your note, the report keeps the text of the note, so a moderator can still read what was reported after the note is gone. The report and that text stay for {{report_days}}, also when you or the person who reported it erase an account.
- Hide notes: [Settings, then Privacy](/settings/privacy) has a switch called Hide notes. It stops other people's notes from showing in your row. Your own note stays in the row, so you can read who liked it and delete it, and it stays visible to the people who can see it. The switch is one of your settings, and your export holds it.
- Erasure and export: erasing your account deletes your note and the likes you gave to notes. The likes that others gave your note go with the note. Your export holds your note, with its text and its times, for as long as the service holds it, even after it stopped showing, and the likes you gave to notes, each with the number of the note and the time. It does not hold the names of the people who liked your note.

## Instants {#instants}

An instant is a photo that you take with the camera of the app and send to the people who follow you and whom you follow. Each of them can open it once, in the {{instant_hours}} after you send it. This section says what the service does with it.

- What an instant holds: the photo, a caption if you wrote one, the time you sent it, and for each person who opened it their account, the time they opened it and the reaction they gave, if any. The app sends only a photo that its camera takes at that moment, and it has no way to pick one from your device.
- Who sees it: the people who follow you and whom you follow, as long as neither of you has blocked the other, they have not muted you, they have not chosen to hide Instants, and your account and theirs are active and not restricted. Each person opens it once. The service records the open before it sends the photo, so a second request gets nothing, and an open whose answer is lost on the way still counts as opened. You see who opened it, when, and the reaction they gave. People who blocked you, people you blocked and accounts that are no longer active are not shown. Nothing ranks or recommends an instant. A person who opens it can still capture their screen, and the service cannot prevent that.
- Not end to end encrypted: the server can read the photo. The server stores it in a private file that has no web address: the web server refuses that kind of file, and no answer of the service holds a link to it. The operator and the people who run the server can read the photo, and so can a moderator when it is reported. The caption is plain text in the database. Reactions are not encrypted either: the server stores them in a form it reads, and of the people who use the service only you see them. A reply to an instant is an ordinary chat message. It is encrypted on your device like any other message, the server cannot read it, and the first line that says it replies to an instant is part of it. The photo is not.
- Why and on what basis: to let you send a photo to the people you chose, and let them open it, react and reply. The basis is the contract you enter when you accept the terms (Article 6(1)(b)), and the table of legal bases above lists it. What a report keeps of an instant rests on the basis for reports and moderation in the table above.
- How long: a person can open it for {{instant_hours}} after you send it. You can unsend it at any time, and a person who has not opened it can then never open it. The photo stays in Your instants, a list that only you see, for {{instants_archive_days}} from sending, whether it was opened, unsent or has run out. Then the service deletes it, with the record of who opened it and what they reacted, usually within {{instant_purge}} after that. You can delete one from Your instants at once. Its photo, the record of who opened it and the reactions go with it, and the file leaves the server usually within {{file_removal}}. An instant that a report holds is the exception, as the next point says.
- Reports: a person who opened your instant can report it. While a report holds an instant, the service keeps the photo, its caption and the record of who opened it and what they reacted, for the moderators, for up to {{evidence_days}} after the report, also when you unsend or delete it, when it passes the time in Your instants, and when you erase your account. The service deletes all of it usually within {{instant_purge}} after the hold ends, and the file leaves the server usually within {{file_removal}}. This is the only exception to the deletion above. Moderators can see an instant only while a report about it is open or the hold has not ended. They see the photo, the caption, the account that sent it, and when the people who reported it opened it. The report and the decision stay for {{report_days}}. If a moderator removes an instant that you had not already deleted, you get a statement of reasons, as for a post.
- Hide Instants: [Settings, then Instants](/settings/instants) has a switch called Hide Instants. It hides the Instants entry and stops showing other people's instants to you. They still count as never opened, and their {{instant_hours}} still run. The switch is one of your settings, and your export holds it.
- Copies: the photo file is left out of the off site copies of the files in the setup shipped with the software, so a photo you deleted cannot come back from one, and the off site copies of the files leave out export files too. An export you made is your own copy: deleting an instant later does not reach it, and the service deletes the export file from the server usually within {{file_removal}} after its link expires, and the link expires {{export_link_days}} after the export is made. The off site copies of the database, with the changes they replay, keep the row of an instant, with its caption, who opened it and their reactions, without its photo, for the time the retention section gives for database backups. A restore brings the instants back without their photos.
- Erasure and export: erasing your account deletes your instants, their photos, the record of who opened them and what they reacted, and the opens and reactions you left on other people's instants. An instant that a report holds, with its photo, its caption and the record of who opened it and what they reacted, stays until its hold ends. The export holds the instants that are still in Your instants, each with its caption, state and time sent, and the photos in its media folder. For each instant it lists the accounts that opened it, by number, with the time and the reaction, leaving out the same accounts that Your instants leaves out: people who blocked you, people you blocked and accounts that are no longer active. It also holds the list of instants you opened, each with the number of the instant, the account that sent it and the time, but no photo, and your Hide Instants setting.

## Who can see your data {#visible}

- Other people who use the service can see your profile and your posts. If you make your account private, only people you approve can see your posts. Accounts under 18 start private.
- People you share an accepted chat with can see when you are online, unless your Show activity setting is off. It is off from the start for accounts under 18. This version of the app has no screen for that setting, and the operator has no tool to change it for you, so it stays as it started.
- Files such as photos are served by link. Anyone who holds the link to a file can open it until the file leaves the server, which is usually within {{file_removal}} after the post is deleted, or after the {{deletion_grace_days}} wait when you erase your account, or up to {{evidence_days}} later when a moderator preserved it as evidence. The photo of an instant is the exception: it has no link. Copies already in someone's browser can stay there. So a private account's files are only as private as the links you and your followers pass on.
- Moderators can see reports and the content reported, and what they decide is written to the log.
- Notes: the people who follow you and whom you follow, as the [notes section](/legal/privacy#notes) says. A note is not encrypted, so the operator and the people who run the server can read it.
- Instants: the people who follow you and whom you follow, as the [instants section](/legal/privacy#instants) says. An instant is not encrypted, so the operator and the people who run the server can read it.
- The operator and the people who run the server can reach the data in the database. They cannot read the contents of your chats.
- If the operator uses providers, such as a hosting company or a storage provider for off site copies, they handle data on the operator's behalf. The operator block above lists the providers the operator named. If it lists none, the operator has named none. The software has no advertising or analytics service and sends your data to none.
- Authorities: the operator may have to hand data to an authority that asks for it as the law requires.
- A person who sent a notice about content is shown a summary of what was decided and on what ground, never the details about the account concerned.
- In the setup shipped with the software, encrypted copies of the database and the stored files are kept off site by a storage provider. The copies are encrypted before they leave the server, with keys the provider does not have. The provider can still see the names and sizes of what it holds and when it was stored, a checksum of each archived change of the database, and a marker for each finished base backup.
- Your data export is made for you alone. Its link is a secret address, so anyone who holds it can open the file while it works. Do not share it.

## How long the service keeps it {#retention}

These times are the ones this instance is set to. They come from the server each time you open the page, or from the last answer this browser kept when the server cannot be reached.

- Your account, posts, comments, likes and follows: until you or a moderator delete them. If you delete the account, they are erased after a wait of {{deletion_grace_days}}. The erasing runs once an hour, so it usually comes within an hour after that; a large backlog can take longer.
- Stories: no longer shown after {{story_hours}}, and deleted within an hour after that.
- Notes: no longer shown after {{note_hours}}, and deleted, usually within {{note_purge}} after that, or at once when you replace or delete them. A report of a note keeps its text for {{report_days}}.
- Instants: people you sent one to can open it for {{instant_hours}}. You keep it in Your instants for {{instants_archive_days}}, then it is deleted, usually within {{instant_purge}}. A photo that someone reported is kept for moderators for up to {{evidence_days}} after the report.
- Uploads that were never attached to a post: {{upload_pending_hours}}. Uploads that failed: {{upload_failed_days}}.
- Sessions: at most {{session_days}}, and one that nobody uses for {{session_idle_days}} ends sooner. The record of a session is kept {{session_record_days}} after it ends.
- Notifications: {{notification_days}}.
- Feed records tied to your account, and feed counts: {{feed_record_days}}.
- Chat messages: until every device has received them, and at most {{chat_message_days}}. Chat attachments: {{chat_message_days}}. Invitations to join a chat: until fetched, and at most {{chat_message_days}}. Transfers to a new device: {{transfer_days}} or until fetched. One time key packages: {{key_package_days}}. A revoked device: {{revoked_device_days}} after you revoke it, or later while a chat backup it wrote still exists or a history transfer names it.
- [[configured]] The model files, the profile made from the posts you watched and the training files made from the records: at most {{rank_records_days}} from when they were built. The server measures that age from the oldest of these files as the operator's system dates them, checks it at start and on every ranked request, and stops using the files once any of them is that old. Then your feed shows the newest posts first and your Reels are ordered by likes, comments, completed views and age. The operator deletes the training files and rebuilds the model files and the profile within that time, and restarts the server. Erasing your account leaves you out of the next rebuild; until then the server may still hold your profile, but it stops using every file at most {{rank_records_days}} after they were built.
- Who is in each chat, the current state of each membership (asked, accepted, declined, left, removed) and who added whom: while the chat exists. Erasing your account deletes your membership of every chat, and the chat itself when nobody who asked or accepted is left in it. How far each device has read: until the device is removed from the chat or deleted, which erasing your account does.
- Chat backups: until you replace or delete them, or delete the account.
- Reports, moderation decisions and statements of reasons: {{report_days}}.
- Evidence held for the authorities: {{evidence_days}}.
- The security log: {{audit_log_days}}. The service never keeps it for less than {{audit_floor}}.
- Data exports: the link works for {{export_link_days}}.
- Fingerprints of files that were removed for breaking the rules: no expiry date, as the list above says.
- The service's own logs, which can name your user number, and the web server's error log, which can show an internet address: at most {{log_days}} when the operator uses the settings shipped with the software. The operator is responsible for keeping that limit. The logs hold no message content and no email address. The database's own error log is not covered by that limit: the settings shipped with the software set no time limit for it, and it can quote values from a statement that failed, such as a username. The operator is responsible for rotating it.
- Your internet address: the application never stores it.
- Off site copies, in the setup shipped with the software: database backups for about {{backup_days}}, and the newest base backup is always kept, however old. A file deleted from the server leaves the off site copy of the files at the first nightly backup run after {{blob_backup_days}}, as long as the nightly backups succeed; while they fail, older copies are kept.

## Your age {#age}

You must be at least {{min_age}} to sign up. The service refuses a birth month that makes you younger. What it keeps of your age is described under "What the service keeps and why".

## Your rights and where to use them {#rights}

These are your rights under Regulation (EU) 2016/679 (the GDPR), and how to use each one in the app.

- Access, Article 15, and portability, Article 20: take a copy of your data with [Download your data](/settings/export) in your settings. It is usually ready within minutes. If it cannot be built you are told on the export screen. Its link works for {{export_link_days}}. You can ask for one export every {{export_interval_hours}}. If you delete your account and restore it, one more export is allowed at once, but never more than {{export_builds}} in {{export_interval_hours}}. What the archive holds is listed after this list.
- Rectification, Article 16: change your profile under [Settings, then Profile](/settings/profile). Your posts and comments cannot be edited. You can delete them where you made them and post them again, or write to the privacy contact above to have one corrected. A note is changed by posting a new one, which replaces it.
- Erasure, Article 17: use [Delete your account](/settings/delete), reached from your security settings. You confirm with your username and your password or a passkey. The account is hidden at once and erased after a wait of {{deletion_grace_days}}, during which you can sign in and restore it.
- Restriction, Article 18: there is no button for it. Write to the privacy contact above and say what you want.
- Objection, Article 21: see [Your right to object](/legal/privacy#object) just below.
- Complain, Article 77: you may complain to the supervisory authority named above, or the authority where you live, where you work or where you think your rights were broken.

## Your right to object {#object}

[[unconfigured]] Where the service relies on legitimate interests (security, the records kept in Ranked, the date you turn 18, and moderation beyond the legal duty) you may object at any time, on grounds relating to your situation. Write to the privacy contact above. You can also stop the Ranked records yourself by switching your feed to Newest first and your Reels to Popular.

[[configured]] Where the service relies on legitimate interests (security, the records kept in Ranked, the models and the profile made from them, the date you turn 18, and moderation beyond the legal duty) you may object at any time, on grounds relating to your situation. Write to the privacy contact above. You can also stop the Ranked records yourself by switching your feed to Newest first and your Reels to Popular.

## Decisions made by software alone {#automated}

Two decisions are taken by the software alone. A sign up is refused when the birth month given is below the minimum age. An upload of exactly the file of a post that was removed for breaking the rules is refused. Neither comes with a statement of reasons beyond the message the app shows. Write to the privacy contact above to have a person look at either.

[[unconfigured]] Ranked orders your feed by the likes, comments, completed views and age of each post. The records described above are kept to train later versions of the ranking. Ranked decides nothing else about you.

[[stage2]] Ranked orders your feed and your Reels with models trained on the records described above, and decides nothing else about you.

[[fallback]] Ranked is set up to order with models trained on records kept while a model is in use. No model is in use now, so your feed shows the newest posts first and your Reels are ordered by likes, comments, completed views and age, and Ranked keeps no records about you. Ranked decides nothing else about you.

## What your export holds {#export}

The export is one archive of files in JSON format, with your photos and videos beside them:

- account.json: your profile and settings, whether a password is set, your passkeys by id and name, how many recovery codes you have and how many are unused, the public key of your chat identity, your sessions, the security events about your account, what happened and when, whether you are an adult and, while you are under 18, the date you turn 18.
- social.json: your posts and stories with their captions, your comments, your likes, the posts you marked as not interested, your note and the likes you gave to notes, and your instants with who opened them, the instants you opened and your Hide Instants setting.
- graph.json: who you follow and who follows you, follow requests sent and received, your blocks and mutes, your notifications and your counts.
- devices.json: your devices, with their name, state and dates.
- chat.json: your chats and who is in them.
- safety.json: the reports you made, including the readable text of any chat message you reported, and the statements of reasons you received.
- manifest.json, and a media folder with the largest version of each of your photos and videos, and of the photos in Your instants.

It does not hold message text, because the server cannot read it. It also does not hold the records of what you were shown and did in Ranked, the full security log, the reports about you or the moderation actions on your account. Ask the privacy contact for them.

[[configured]] It does not hold your profile made from the posts you watched or your rows in the training files either. Ask the privacy contact for them.

## What stays after you delete your account {#after-deletion}

After the wait, the service erases your account, your posts, comments, likes, follows, devices, chat identity, backups and sessions, and the records of what you viewed. A few records stay for a set time so that decisions can be checked, appealed or shown to an authority:

- Reports about you, the decisions moderators took about you and the statements of reasons you received stay for {{report_days}}, with your user number, because they are records of decisions.
- The security log stays for {{audit_log_days}} with your user number. It can also hold the numbers of your passkeys, devices and sessions.
- Records of what other people viewed that name you as the author stay for up to {{feed_record_days}}, until they are dropped.
- Reports you made stay for {{report_days}} without your name on them.
- A report of your note keeps the text of the note for {{report_days}}. Your note itself, and the likes you gave to notes, are erased.
- An instant that someone reported stays for moderators until its hold ends, {{evidence_days}} after the report at most, with its photo, its caption and the record of who opened it and what they reacted. Then the service deletes it all. Your other instants, and the opens you left on other people's, are erased.
- [[configured]] Where this instance ranks with models, your profile made from the posts you watched and your rows in the training files stay until the operator rebuilds the files without you. The server stops using every file at most {{rank_records_days}} after they were built.
- Messages already delivered to other people's devices cannot be deleted by the server. A direct chat stays for the other person.
- Your username becomes free, and anyone can register it again.
- Erased data can stay in the encrypted off site database backups until they are replaced: in the setup shipped with the software, about {{backup_days}}, or longer while no newer base backup has been made.
- The server's own operating logs can contain your user number. They are kept {{log_days}} at most, and the retention section says how.

## Cookies and what your browser stores {#cookies}

The service sets one cookie, named sid. It keeps you signed in. It is only sent to this service, scripts cannot read it, and it ends when you sign out or after at most {{session_days}}. There are no advertising or analytics cookies.

Your browser also stores, on your device only, these things:

- Kept until you clear them: a note that you are signed in ("signed-in"), whether you have seen the introduction to the ranked feed ("ranked-intro-seen" followed by your user number), which stories you have already watched ("stories-seen"), the id of your last data export ("sn-export-" followed by your user number), your chat identity and chat data, and the files the app keeps so that it can open offline.
- Kept only until the browser closes the tab: the place in the story you were watching ("story-spot"), a mark that the app already reloaded the page once after a part of the video player failed to load ("player-reloaded"), a hash of each code of a new device that this tab already answered when linking it ("sn.link.said"), and the page history details the app framework keeps (keys starting with "sveltekit:").

Clearing the site data in your browser removes them. Signing out does not remove your chat identity from this device, so on a shared computer clear the site data when you are done.

## How changes are announced {#changes}

The date at the top is the date the text of this notice last changed. The figures in it come from this server's settings each time you open the page, so the operator can change a figure without that date changing. The terms carry a version number, which is {{terms_version}} now, and every new sign up has to carry the current one. The service sends no email and no push message, and it does not ask people who already have an account to accept a new version, so it cannot tell you of a change by itself. Look at this page and the terms page from time to time.
