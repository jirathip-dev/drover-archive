## Summary

Decision: tapping a design preview (or an `.html` file in a thread) opens one full-screen viewer over the page. It shows the live page in a sandboxed frame at the sha the ask records, with `[html] [image]` and `[390] [1440]` switches in a bottom bar. A 1440 page on a phone is fitted (27%) and can be pinched and panned. Image mode is today's image viewer. A design with only PNGs opens in Image mode, labelled `image only`.
Screens: the entry points (ask card, PNG-only card, thread attachment); the viewer in HTML mode; the viewer in Image mode, each at 390 and 1440.
Open questions: (1) The brief said "SwiftUI", but this is a web feature, so I drew HTML on `board.css`. Is that right? (2) Image mode pairs PNGs to the width switch by their `-390` / `-1440` file-name suffix, and a PNG with neither suffix shows under both widths. Is that the rule you want? (3) The sha and `sandboxed` sit in the title line, which truncates at 390 (the sha stays visible, `sandboxed` is cut). Is that enough, or should `sandboxed` be a tag in the bar?

## How it is drawn

`index.html` is a static mockup on the real `web/dist/board.css` (copied in), with the github-dark scheme's tokens set inline as
`theme.ts` would set them. `viewer.css` holds the only new rules (existing tokens only). They move to `web/src/board.css`.
`mock.js` opens the viewer for `#v=html|image|only&w=390|1440[&z=1][&menu=1]`. The page being viewed is `sample/index.html`,
a small made-up design with its own script (tabs, a hosts menu, and a `scripts: on` line it writes). It loads in a
real `<iframe sandbox="allow-scripts">`, so every HTML-mode shot shows a sandboxed page whose scripts ran.
`sample-390.png` and `sample-1440.png` are that page's own renders, the PNGs that Image mode and the card previews show.

`sh docs/design/design-viewer/shoot.sh <chrome-headless-shell>`, run from inside the folder (chrome-headless-shell 1243; 390 at DPR 3, 1440 at DPR 2).

## Images

| image | decision it shows |
|---|---|
| `card-390.png`, `card-1440.png` | Entry points. A design ask card keeps its small PNG previews, each marked `live` when the folder has HTML, with the line `tap a preview: the live page · its PNGs under [image]`. A tap opens the viewer in HTML mode at the preview's width. The PNG-only card (a SwiftUI design) has no `live` mark. A thread message with an `.html` attachment draws it as a file tile (`</> held.html`) in the same `images` row, and a tap opens the same viewer. Needs-human cards and /desk use the same block. |
| `html-390.png` | HTML mode, 390 on a phone. The page fills the screen at 100%. Title line: `drover #2658 · load  index.html · @ design 1a2b3c4 · sandboxed`. Bottom bar: `[html] [image] [390] [1440] … [close]`, with the chosen ones underlined green like `.chips`. |
| `html-1440-on-390.png` | HTML mode, 1440 on a phone. The page is laid out at 1440 and scaled to fit (27%), with the corner label `27% · pinch to zoom, drag to pan`. The page's own script ran, inside the sandbox. |
| `html-1440.png` | HTML mode, 1440 on a desktop, at 100%. The sample's hosts menu is open, showing that menus and hover states are live (the point of the issue). |
| `html-390-on-1440.png` | HTML mode, 390 on a desktop. A 390 column is centred with a 1 px edge, over the scrim. |
| `image-1440-on-390.png`, `image-1440.png` | Image mode. The PNG of the chosen width is fitted, with today's viewer controls: `[‹] 1 / 2 [›]`, `save`, `[close]`. On a phone the bar wraps to two rows, with the switches on top. |
| `image-zoomed-390.png` | Image mode zoomed to 250% on a phone, panned (`drag to pan, double tap to fit`). This relies on #2657's tap and pan fix. |
| `image-only-390.png` | A PNG-only design (SwiftUI previews). There is no `[html] [image]` switch, only an `image only` tag. The width switch stays when both widths exist. |

## Behaviour (for impl)

- **Route:** `GET /api/v1/design/<fleet>/<issue>-<slug>/<sha>/<path>` serves blobs from the `design` branch at that sha,
  read-only, with the path confined to the folder (`..` and absolute paths refused). It sends
  `Content-Security-Policy: default-src 'self' 'unsafe-inline'; connect-src 'none'; frame-ancestors 'self'; sandbox allow-scripts`
  with `'self'` meaning the folder's own route prefix. No cookies are read or set. Git stays off serve's request path
  (repo rule): the blobs come from the design store drover fills when it moves the renders.
- **Frame:** `<iframe sandbox="allow-scripts">` and no `allow-same-origin`, so the origin is opaque. `parent.document`
  throws, and a `fetch('/api/v1/…')` fails under the CSP. The WebKit test checks both, and it checks a card tap, the
  HTML/Image switch and the width switch at 390.
- **Fit:** the frame is laid out at the chosen width, scaled by `min(1, screen / width)` and given a height of
  `screen height / scale`. A pinch zooms between that scale and 1, and a drag pans while zoomed.
- **Pages:** a folder with several `.html` files pages through them with the same `‹ n / N ›` as images. Image mode
  pages through the PNGs of the chosen width.
- **One block:** the viewer replaces today's `viewer()` in `web/src/blocks.ts`. Image mode is that viewer. The
  `images` block item gains an optional `html` (the page to open) and an `.html` attachment item, and nothing else
  changes.

## blocks check

The repo's guard (`blocks check`, `.blocks/guard.json`): `41 screens checked: 0 new errors, 16 known, 20 ignored,
1 warnings. PASS`. The viewer is a page overlay (like today's image viewer), not a JSON screen, so it adds no screens to check.

## Stand-ins

None in blocks terms. The `live` mark and the `.html` file tile are new `images` item fields drawn by the page's
`blocks.ts`.

## Renders

`2658-design-viewer/` at c654394
