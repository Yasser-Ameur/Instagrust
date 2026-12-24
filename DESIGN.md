# Instagrust visual identity

This file is the product's look. The app reads it through `web/src/app.css`, the landing page through `site/index.html`, and the README media is captured from the app in both themes. The values below are the ones `web/src/app.css` already declares; a value on any surface that is missing here is a bug in one of the two. The technical design of the system is `docs/spec/DESIGN.md`, a different document.

The product is for people on a phone who want to keep up with the people they chose, in an order they choose. It is a photo first app: white paper in the light theme and true black in the dark one, so a picture is the brightest or the most colourful thing on the screen, set in the system's own sans, with one rust accent that marks where the reader can act. The layout is the familiar one of a photo network, a slim top bar, a row of stories, edge to edge posts and a bar of icons at the foot; the identity is the rust accent, the orange camera and the feed switch. The adjective pair is plain and deliberate.

## Not this

- The purple to orange gradient, the wordmark and the icon set of the large photo networks. The mark is a camera in the same tradition, on an orange ground.
- Blue as the brand hue, which the privacy messengers and the open networks around it share.
- A dark-only "secure" look with green terminal text.

## Colour

```css
:root {
	--bg: #ffffff;
	--surface: #ffffff;
	--text: #111111;
	--text-muted: #5f5f5f;
	--border: #dbdbdb;
	--hairline: #efefef;
	--accent: #9c3b1f;
	--on-accent: #ffffff;
	--focus: #1d4ed8;
	--placeholder: #efefef;
	--like: #e0243a;
	--ring-from: #9c3b1f;
	--ring-to: #d97706;
	--ring-seen: #c4c4c4;
}
@media (prefers-color-scheme: dark) {
	:root {
		--bg: #000000;
		--surface: #121212;
		--text: #f5f5f5;
		--text-muted: #a8a8a8;
		--border: #363636;
		--hairline: #1f1f1f;
		--accent: #f29a7c;
		--on-accent: #000000;
		--focus: #8ab4ff;
		--placeholder: #1c1c1c;
		--ring-from: #f29a7c;
		--ring-to: #f5a524;
		--ring-seen: #3d3d3d;
	}
}
```

`--like` is the filled heart and is the same in both themes. The story ring is a two tone gradient from `--ring-from` to `--ring-to` for a story not yet seen and the flat grey `--ring-seen` for one already seen; the state is also said in words to a screen reader, so the ring is never the only cue.

Measured with `contrast.py` of the project-design skill (WCAG relative luminance):

| Pair | Ratio | Floor |
|---|---|---|
| text on bg, light | 18.88 | 4.5 |
| text-muted on bg, light | 6.39 | 4.5 |
| text-muted on placeholder, light | 5.55 | 4.5 |
| accent on bg and surface, light | 6.87 | 4.5 |
| on-accent on accent, light (#ffffff on #9c3b1f) | 6.87 | 4.5 |
| focus on bg, light | 6.70 | 3 |
| text on bg, dark | 19.26 | 4.5 |
| text on surface, dark | 17.18 | 4.5 |
| text-muted on bg, dark | 8.83 | 4.5 |
| text-muted on surface, dark | 7.88 | 4.5 |
| text-muted on placeholder, dark | 7.17 | 4.5 |
| accent on bg, dark | 9.69 | 4.5 |
| accent on surface, dark | 8.64 | 4.5 |
| on-accent on accent, dark (#000000 on #f29a7c) | 9.69 | 4.5 |
| focus on bg, dark | 10.05 | 3 |
| focus on surface, dark | 8.97 | 3 |
| like on bg, light, as a graphic | 4.68 | 3 |
| like on bg, dark, as a graphic | 4.48 | 3 |
| like on surface, dark, as a graphic | 4.00 | 3 |
| ring-from on bg, light | 6.87 | 3 |
| ring-to on bg, light | 3.19 | 3 |
| ring-from on bg, dark | 9.69 | 3 |
| ring-to on bg, dark | 10.29 | 3 |

The hairline and the border are decoration only (1.15 and 1.38 on white, 1.27 and 1.74 on black); every control that needs an edge also has a fill or a label. The seen ring (1.74 and 1.93) marks a state that the story's accessible name also states.

## Type

System fonts only, because the content security policy allows no remote font. The stack is the one in `web/src/app.css`: `system-ui, -apple-system, 'Segoe UI', Roboto, 'Noto Sans', 'Helvetica Neue', Arial, sans-serif`. Pages outside the feed keep body at 1rem and line-height 1.5, small text 0.875rem, headings up to `clamp(1.75rem, 1.2rem + 2.4vw, 2.5rem)`. The feed's own chrome (the top bar, the sidebar, the post card, the stories row) sets 14 px text on an 18 px line (`--text-chrome`, `--leading-chrome`), names in weight 600, and 12 px muted meta (`--text-meta`) for the time and the comment link. Code and commands use `ui-monospace, SFMono-Regular, Menlo, Consolas, monospace`.

## Shape and space

Media in the feed has no radius on a phone, where it runs edge to edge, and 4 px from 768 px up (`--radius-media`). Controls are 8 px (`--radius-sm`), sheets and dialogs 12 px (`--radius`), and a pill is fully round. Spacing steps 4, 8, 12, 16, 24 and 40 px. Hit area 44 px, also for a control drawn smaller than that. A post has no card border and no shadow on a phone. Shadow only on a thing that floats: a menu or a sheet. Focus ring is 2 px `--focus` with a 2 px offset.

```css
--container-max: 1040px;
--gutter: 16px;
--section-y: 72px;
--focus-ring: 2px solid var(--focus);
--feed: 470px;
--topbar: 48px;
--tabbar: 52px;
--side: 244px;
```

## Shell

A signed in phone (under 768 px) has a slim top bar of 48 px with New post (a plus) at its start, the mark and the wordmark in the middle and Notifications (a heart, with a dot while something is unread) at its end, and a fixed bar at the foot with exactly five icon only tabs, in this order: Home, Reels, Chat (in the centre, with a count badge once the chat screens report one), Search and Profile, which shows the viewer's own photo with a ring while it is the current page. Nothing else is in the bar. The labels stay as the accessible names. Both bars respect the safe areas and are solid, with a hairline. Swiping sideways between the tabs is not built: it would fight the stories row, the photo carousels and the browser's back gesture.

From 768 px a fixed sidebar replaces both. At 768 to 1023 px it is 72 px wide and shows icons only; from 1024 px it is 244 px wide with the wordmark on top and each entry as an icon and a label, the current one in bold with a filled icon, in this order: Home, Reels, Chat, Search, Notifications, New post, Profile, and at the foot More, a menu with settings and the feed explanation. For a moderator, Moderation follows Profile in the sidebar and sits before Notifications in the top bar of a phone. The feed column is centred with media 470 px wide. From 1160 px a right rail 320 px wide shows the viewer's own account and a short list of the most followed accounts, which is the one list of people the server offers.

The Ranked and Newest first switch stays, because it is the product's point, but it is a slim two segment control 32 px tall (the hit area is 44 px) at the top of the feed that scrolls away with it. The icon beside it leads to the explanation of how feeds work. There is no Refresh button: pulling the feed down on a touch screen and choosing Home again, which scrolls to the top, ask for new posts.

## Screens

The same tokens carry every other screen. Lists and forms use 48 px rows with a chevron at the end and a hairline between them, one field style (a soft filled field, 44 px tall, 16 px text) and one primary button (the accent with its on accent text).

- Profile. A large picture (77 px on a phone, 150 px from 768 px) with the story ring when the person has a story, the username and the main action on one row (Follow, Following or Requested; Edit profile and a settings menu on one's own), a menu for block, mute and report, then posts, followers and following as bold numbers, the display name and the bio with its line breaks. The grid has three columns with 2 px gaps on a phone and 4 px from 768 px, square tiles, a small icon on a carousel or a video, and like and comment counts over a tile where a pointer can hover. A Reels tab appears only when the person has reels. A private profile that is not followed says "This account is private"; an empty one says "No posts yet".
- Search. A rounded field with a clear button; before anything is typed the page shows the popular reels the server already lists, and results are rows with the picture, the bold username and the display name in muted text. Searches are not remembered, so there is no recent list.
- Reels. On a phone the band over the video is 48 px with a soft shade and one 44 px slot for each control: the Ranked and Popular tabs, the information icon, the camera and, last, the sound toggle, none over another, at 320 px as at 390 px. One reel fills the stage and the pager snaps to each. The author, a Follow pill and a two line caption with "more" sit bottom left over a scrim, the like, comment, share and more actions in a column on the right, a thin progress line at the foot and a sound toggle at the top. A tap pauses and shows a brief glyph. From 768 px the stage is the shorter of 9:16 of the room and the width less 256 px, centred; the action column stands 16 px beside it and the up and down arrows 24 px beyond the column, all inside the window. Ranked and Popular stay in a compact switch above.
- Post. A phone shows the post card and its comments under it. From 1024 px the post is two panes: the media on a near black ground, and a 400 px column with the author, the caption, the comments and the comment box. A comment is the picture, the bold name and the text, the time under it in muted text. The comment box is a borderless field with a Post button that is enabled only when it holds text.
- New post. Three steps: choose or take a photo, look at it, write the caption and share. A bar at the top keeps Back or Close at its start and Next or Share at its end, and the large square for the photo is the same size for the choice and for the preview, so nothing moves between them.
- Notifications. Grouped under Today, This week and Earlier. A row is the picture, a sentence with the name in bold, the time in muted text and, on the right, a thumbnail of the post or a Follow button. Follow requests are the first row and open the list of requests.
- Chat. Inbox rows have a 56 px picture, a bold name while a chat is unread, a muted last line and a dot. A thread has bubbles with 18 px corners, the viewer's on the accent and the other person's on a neutral surface; bubbles in a run join with a tighter corner, and a centred muted time opens each run. The composer is a rounded field and Send shows only when there is text. The Chat tab carries the count of conversations with something new.
- Bars of a screen's own. On a phone the notifications, post, profile, settings, search, reels, new post and chat screens draw one sticky 48 px bar in place of the logo bar: a back arrow at the start where the screen is a step down, the title (centred, or at the start on the inbox and one's own profile) and the tools at the end. Home alone keeps the logo bar and, from 1160 px, the right column. Over the reels the tab bar turns black with white icons, and the Ranked and Popular tabs are text over the top of the picture on a soft shade.
- Feed width and the post pane. The feed is one column 470 px wide, centred. From 1024 px a post is the picture beside a 400 px column that scrolls the caption and comments and keeps the action row, the likes and the date above the comment field. A liked heart keeps the like colour on every row. The photo counter is a small 12 px chip and the arrows are 30 px discs with a 44 px hit area.
- Chat. The composer is one pill: a round camera at the start, the field, then the voice and file buttons, which Send replaces once there is text. The thread has a single 56 px header with the back arrow, the picture, the name, and the security code or the members as an icon. The inbox bar holds the title and a compose menu, and the row of notes stands under it. The own bubble uses a fixed rust with white text that passes contrast in both themes.
- Profile header and explore. On a phone the picture (76 px, 86 with the ring) sits beside the display name and the three counts, with the bio and one row of equal buttons under them: Edit profile and Share profile on one's own, Follow or Following and Message on another person's, with the menu in the bar. Message opens or starts a chat with that person through the chat start screen, and it is left out, with no gap, while chat is off on the server (GET /meta), while the viewer has no device that is not revoked (GET /me/devices), and until both are known. Share profile uses the device's share sheet where there is one and otherwise copies the profile link and says "Link copied." in a line over the tab bar for three seconds; closing the sheet says nothing. Explore is a dense grid of squares in which every tenth tile is a two row tile.
- Notes. The tray is a row of 60 px round pictures that scrolls sideways inside itself, each with its note in a small rounded bubble above it, the text on the soft fill in two lines at most, the reader's own tile first with a plus on the picture while there is no note and the note in the own bubble colour once there is one. A tile is 80 px wide and as tall as the row, so its hit area is well over 44 px. The sheets that leave a note and read one use the dialog style of the rest of the app: the person's picture over the note in its bubble (the compose sheet shows the note as the tray will), the soft filled field, the accent for the one main action and the like colour for a liked note. No colour is added to the tokens, in the dark theme as in the light one.
- Stories. Pause and sound are small icons in the top row; Previous and Next are discs beside the picture 32 px discs 16 px outside the stage on wide screens (the stage is the shorter of 9:16 of the height and the width less 112 px, so a disc never leaves the window) and are reached by keyboard or by tapping the picture halves on a phone. From 768 px the mark and name stand in the top corner of the screen, Close in the other.
- Two pane chat. From 1024 px the inbox is a pane 350 to 400 px wide on the start side with a hairline at its edge, kept in view while the open thread, or the screen for a new message, fills the rest and scrolls with the page, and the page has no right column. With no thread open the pane shows a 96 px chat icon, "Your messages" and a Send message button. Under 1024 px the inbox and the thread are separate screens as before. The inbox is its own component, and its top holds the tray of notes, in the pane as on a phone.
- Settings, sign in and sign up. Only the rows, fields and buttons above; no wording changed.

## Motif and mark

The mark is a white camera outline, a rounded square with a round lens and a dot, on an orange tile. The tile runs from amber (`#ffa62b`) at the bottom left through orange (`#f7620a`) to red orange (`#d42e08`) at the top right. The file is `web/static/icon.svg`, and `web/scripts/icons.mjs` draws the PNG icons from the same numbers. The same drawing, in its own colours in both themes, stands beside the wordmark in the top bar and the sidebar. Orange belongs to the mark only: text and controls keep the accent, which has the contrast for them. The motifs from the mechanism are the feed switch, a two option control with the chosen option filled, and the story ring, the accent running to amber. The ring and the mark are the only gradients in the app.

## Motion

Presses and sheets move for 150 to 200 ms on an ease out curve (`--ease`, `--dur-press`, `--dur-sheet`), and only opacity and transform change, so nothing moves the layout. A press scales a control to 0.96. A like pops the heart once; a double tap on a photo shows a large heart that grows and fades. Loading blocks shimmer. With `prefers-reduced-motion` set there is no scale, no slide and no shimmer: a double tap shows the heart briefly and still, a sheet appears at once, and the loading blocks stay flat. The landing page switch reorders its list at once, and anchor scrolling is smooth only when reduced motion is not set.

## Voice

- Say what the thing does in the words the product uses: "Ranked", "Newest first", "recovery key".
- State a limit as a limit: what is not built is said plainly. The list on the right is "Most followed", not "Suggested for you", because it is not personal.
- No promise the code does not keep.

On voice: "Ranked uses likes, comments, completions and age. It does not use what you watched."
Off voice: "A smarter, more personal feed."

## Surfaces

- `web/src/app.css` holds the colour, type, shape, shell and motion tokens above.
- `site/index.html` reads both colour blocks and the layout tokens.
- `docs/assets/` screenshots are captured from the app in dark and light.
