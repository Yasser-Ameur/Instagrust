# Terms of use

These terms are version {{terms_version}}. They were last changed on 22 December 2026. They are not legal advice.

## Who runs this service {#operator}

{{operator}}

{{not-affiliated}}

The software is free software under the GNU Affero General Public Licence, version 3 (AGPL-3.0). Its source code, for the version that runs here, is linked at the foot of every page.

## Who may use this service

People who are at least {{min_age}} years old may make an account. An account for someone under 18 starts private and is not offered the Ranked mode.

## What you may post

Post only what you have the right to post. Do not post content that is illegal, and do not harass, impersonate or spam other people. Content that breaks these terms may be removed, and the account behind it may be restricted or suspended. When that happens you receive a statement of reasons in Settings.

A note, the short text that the people who follow you and whom you follow can see for {{note_hours}}, is content like a post. The same rules apply to it, anyone who can see it can report it, and a moderator can remove it. A note is not encrypted: the operator and the moderators can read it.

An instant, the photo that the people who follow you and whom you follow can each open once in the {{instant_hours}} after you send it, is content like a post. The same rules apply to it, anyone who opened it can report it, and a moderator can remove it. An instant is not end to end encrypted: the server can read the photo, and a moderator sees it when it is reported. A photo that is reported is kept for moderators for up to {{evidence_days}} after the report, as the privacy notice says. People who open an instant can still capture their screen, and the service cannot prevent that.

When a moderator removes a post for breaking these rules, the service keeps a fingerprint of the file. A later upload of exactly the same file is then refused at once, without a person looking at it, and the app says only that the content is not allowed. A file that has been changed, even a little, is a different file to the service. The fingerprint cannot be turned back into the picture. To have a person look at a refused upload, write to the contact address on the imprint page.

To object to a decision, read the statement of reasons you received. It says how: you can ask for the decision to be reviewed by writing to the contact address on the imprint page, you can refer it to an out of court dispute settlement body certified under Article 21 of the Digital Services Act, or you can go to a court. The service has no complaint form of its own.

## How feeds work {#feed-modes}

You choose how your feed and your Reels are ordered. You can switch at any time with the switch at the top of the feed and of Reels, and the choice is kept for your account.

[[unconfigured]] **Ranked** is the default for adults, where this instance offers it. On your feed it puts recent posts by people you follow first, ordered by their likes, comments and completed views and by how new they are, then older posts by time. On Reels it orders recent public reels the same way.

[[stage2]] **Ranked** is the default for adults, where this instance offers it. On your feed it puts recent posts by people you follow first, ordered by a model trained on the records listed below, then older posts by time. On Reels it orders recent public reels with the same kind of model, and can add reels that are close to a profile made from the posts you watched to the end, liked, commented on or shared. The operator rebuilds the model. The server stops using the model files once the oldest of them is {{rank_records_days}} old, and if they are missing it does not use them at all. Then your feed shows the newest posts first and your Reels are ordered by likes, comments, completed views and age.

[[fallback]] **Ranked** is the default for adults, where this instance offers it. This instance is set up to order with a model trained on records of what Ranked showed and what people did with it, and no model is in use now, so your feed shows the newest posts first and your Reels are ordered by likes, comments, completed views and age. While no model is in use, Ranked keeps no records about you, only hourly totals counted over everyone.

[[records]] While you use Ranked, the app keeps a record of each post it shows you:

- [[records]] when it was shown and its place in the list;
- [[records]] the score it was given and its age;
- [[records]] its counts, its kind and the length of its caption;
- [[records]] how many followers its author has, and whether you follow that author;
- [[records]] the details of the post and of your past interaction with its author: how many of the author's posts you liked or commented on from Ranked in the last {{affinity_days}}.

[[records]] On your feed it also records your views of those posts and what you do with them there: likes, comments, shares and marks of not interested.

[[unconfigured]] The record is kept {{feed_record_days}} and is used to train later versions of the ranking. Switching your feed to Newest first and your Reels to Popular stops the records about you.

[[stage2]] The record is kept {{feed_record_days}} and is used to order your feed and your Reels with the model and to train later versions of it. Switching your feed to Newest first and your Reels to Popular stops the records about you.

[[configured]] The profile made from the posts you watched is one set of numbers for your account, which the operator builds from the records Ranked keeps. A post you marked as not interested is kept out of it. The model files, the profile and the training files made from the records are kept for at most {{rank_records_days}} from when they were built, and the operator deletes the training files and rebuilds the others within that time. The server stops using the files once the oldest is that old. When you erase your account you are left out of the next rebuild; until then the server may still hold your profile, but it stops using every file at most {{rank_records_days}} after they were built.

**Newest first** is the plain mode of your feed. It shows the posts of people you follow in the order they were posted. It keeps no record about you, only hourly totals counted over everyone.

[[no-stage2]] **Popular** is the plain mode of Reels. It shows the same reels in the same order as Ranked and keeps no record about you, only hourly totals counted over everyone.

[[stage2]] **Popular** is the plain mode of Reels. Popular orders reels by their likes, comments, completed views and age and uses no records about you, only hourly totals counted over everyone.

Accounts under 18 see only Newest first and Popular.

## Changes and contact {#changes}

The operator named at the top of this page is the one who offers you the service on these terms. To reach them, use the details there or the [contact page](/legal/contact).

The version number and the date at the top are set when the terms change. The figures in the terms come from the server's settings and can change without them. The service sends no email and no push message, and it does not ask people who already have an account to accept a new version, so it cannot tell you of a change by itself. Look at this page from time to time. Every new sign up carries the current version.
