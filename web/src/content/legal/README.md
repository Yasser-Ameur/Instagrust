# Legal pages

The app shows four pages from the files in this folder: `/legal/terms`, `/legal/privacy`, `/legal/imprint` and `/legal/contact`. They are plain text in a small subset of Markdown: headings (levels 1 to 3), paragraphs, bulleted and numbered lists, links, **strong** and _emphasis_. Anything else, including HTML, is shown as written. A link may go to https, http, mailto or a path of this site.

A paragraph that holds only `{{operator}}`, `{{legal-bases}}` or `{{not-affiliated}}` is replaced by a block: the operator's details, read at run time from `GET /meta`; the table of legal bases; and the sentence that this project is not affiliated with Instagram or Meta.

**Figures are not written in these files either.** Every span of time and every age is a token such as `{{deletion_grace_days}}`, filled from `GET /meta` when the page is shown. Some figures are set by the software and not by the operator (how long a story shows, how long a revoked device stays); those are tokens too, and a test checks each against the code that sets it. `src/lib/legal/tokens.ts` lists every token. The build stops on a token it does not know, a test fails on a figure typed into a file, and a page that holds a token shows only its title until the server has answered. A page that has been shown once keeps working offline for up to 14 days, from the copy of `/meta` the service worker keeps.

**The operator is not written in these files.** Who runs an instance is set in the `[operator]` section of the server configuration (`deploy/config.example.toml` shows every key). The terms, the privacy notice, the imprint and the contact page show it from there. When sign up is open and the required keys are missing, `snd serve` refuses to start in production, and in development the pages show a banner saying this instance has not published its operator details. The release build (`npm run build:release`) refuses to run while a file is missing, is empty, or carries the phrase "Operator placeholder", and names the file. The plain `npm run build` does not check.

## Dates

The first paragraph of `terms.md` and of `privacy.md` says when its text last changed, once each. Move that date in the same change as any change to the text. The figures are not part of it: they come from the server.

## terms.md

The terms of use. It must keep a section whose heading ends in `{#feed-modes}`. The feed screens link to `/legal/terms#feed-modes`, and the section tells people, in plain words, what each feed mode uses and records and how to switch (PRD R29). The text that ships matches the software as built: if you change how a mode ranks or what it records, change the section in the same release. The rest is yours to review: who may use the service, what may be posted, what happens when something breaks the terms.

## privacy.md

The privacy notice. It is written from what the software does, with every factual sentence checked against the design (the retention figures come from the server), and it carries the table of legal bases. The operator is the controller and must review the table and the notice against their own situation before opening the site. If you change what the software keeps, for how long, or what a deletion leaves, change the notice in the same release.

## imprint.md and contact.md

Both show the operator's details from the configuration. The contact page names the privacy contact as the way for people and for authorities to reach the operator (Digital Services Act, articles 11 and 12); if your authorities need a different address, write it into the page.

## Heading ids

Write an id after a heading as `## Heading {#id}`. An id starts with a letter and holds letters, digits, hyphens and underscores.
