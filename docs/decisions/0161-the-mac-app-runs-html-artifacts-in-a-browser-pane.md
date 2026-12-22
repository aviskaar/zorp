---
status: accepted
date: 2026-12-22
---

# The Mac app runs HTML artifacts in a browser pane

**Decision:** In the Mac app, an `.html` file opened in the Files pane runs
as a page, scripts and all, and takes the whole pane like a browser tab. The
pane also opens a web address a person types, such as a dev server on
`localhost:3000`. The browser's own pane is unchanged: `zorp-web` still serves
`.html` under a bare `Content-Security-Policy: sandbox` (ADR 0118), and the
artifact skills still say scripts do not run there.

**WebKit, not Chromium.** The engine is `WKWebView`, which is the engine
Safari uses, ships with macOS and adds nothing to the DMG. Chromium through
CEF would add about 200 MB and is not faster on a Mac. Desktop apps that ship
Chromium do so because they are Electron and run on three platforms.

**The wall is around the page, not a scripting switch.** Before this the web
view turned JavaScript off and wrapped the file in its own `<body>`, so a
canvas animation or a chart a run wrote drew nothing. `ArtifactWebView` turns
scripts on and contains the page another way:

- It loads with no base URL, so the page has an opaque origin and is not the
  server's origin, the app or another file.
- Its data store is non-persistent, and there are no script message
  handlers, so nothing it does outlives the view or reaches Swift.
- A WebKit content rule list refuses every request to loopback, which covers
  the in-process `zorp-web` server, whatever the page asks for. The rest of
  the network is refused too, unless the person turns on the pane's network
  toggle for that page. The toggle is per page and never saved.
- A link or `window.open` goes to the default browser and never replaces the
  artifact.

WebKit's `url-filter` has no `|`. A rule with one fails to compile, and the
view then loads no page at all, so there is one rule per scheme and host.

**A typed address is a person's choice.** `BrowserPage` is an ordinary tab
with back, forward and reload, and none of the artifact's walls, because a
person typed the address, the same as typing it into Safari. It takes `http`
and `https` only. A model never puts an address there: links inside an
artifact still leave for the default browser. Its data store is
non-persistent too.

**Tested by counting connections.** `ArtifactWebViewTests` points a page at a
loopback canary by fetch, image, script tag and WebSocket, and counts what
reaches the socket, with the network toggle off and on. A control without the
rules does reach it, so a zero means blocked and not a broken test.
