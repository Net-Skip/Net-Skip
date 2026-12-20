<!--
Copyright © The Daybrite Project
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# Net Skip

Net Skip is a web browser for phones, tablets and computers. Each tab is the platform's own web
engine (WebKit on Apple devices, Android System WebView, WebView2 on Windows, WebKitGTK and
Qt WebEngine on Linux, ArkWeb on HarmonyOS), and the browser around it is built with
[Day](https://daybrite.dev) from each platform's native controls.

<div align="center">
  <a href="https://play.google.com/store/apps/details?id=org.appfair.app.Net_Skip"><img src="https://appfair.org/assets/badges/google-play-store.svg" alt="Get it on Google Play" height="60"></a>
  <a href="https://apps.apple.com/app/id1640618584"><img src="https://appfair.org/assets/badges/apple-app-store.svg" alt="Download on the App Store" height="60"></a>
</div>

## Features

- Search tabs by title or address. Links open in new tabs beside the page they came from,
  and Reopen Closed Tab brings back the last 25 regular tabs.
- An address bar that completes sites from your history as you type, the way Safari's does, with
  suggestions from your bookmarks, history, open tabs and your search engine.
- Search with DuckDuckGo by default, or Kagi, Google, Bing, Ecosia, Qwant, Startpage,
  Swisscows, Yahoo!, SearXNG, Yandex, Baidu, Dogpile, Gigablast, or any engine whose search
  address you enter.
- Edit a bookmark's name and address in the library. Bookmarks appear as Favorites on the
  start page. Browsing history is searchable and grouped by day.
- Ad and tracker blocking, Off, Light, Strong or Aggressive for every site or just one. The
  filter lists come from their publishers and update on their own; Settings > Filter Lists
  switches single lists on and off and adds lists by address.
- Private tabs on engines with isolated storage. Android System WebView lacks that isolation,
  so private tabs are unavailable there. Files you save in private tabs remain on the device.
- Find in page, page zoom, and restore regular tabs at the next launch. Where the engine
  supports them, use link and image menus, reload without the cache, print or save as PDF.
- HTTPS upgrades stop on failure. Certificate warnings offer a retry or a way back.

## Keyboard shortcuts

| Action | macOS | Windows and Linux |
| --- | --- | --- |
| Previous tab | `⌘⇧[` or `Ctrl+Shift+Tab` | `Ctrl+Shift+Tab` |
| Next tab | `⌘⇧]` or `Ctrl+Tab` | `Ctrl+Tab` |
| Open address or search in a background tab | `⌘Return` | `Ctrl+Enter` |
| Open address or search in a foreground tab | `⌘⇧Return` | `Ctrl+Shift+Enter` |
| Close other tabs | `⌘⌥W` | `Ctrl+Alt+W` |
| Toggle tab overview | `⌘⇧\` | `Ctrl+Shift+\` |
| Back and Forward | `⌘[` / `⌘]` or `⌘←` / `⌘→` outside text fields | `Alt+←` / `Alt+→` |
| Show Downloads | `⌘⌥L` or `⌘J` | `Ctrl+J` |
| Reload without cache | `⌘⌥R` or `⌘⇧R` | `Ctrl+Shift+R` |
| Stop loading | `Esc` or `⌘.` | `Ctrl+.` |
| Zoom in | `⌘=` or `⌘+` | `Ctrl++` |
| Next match in Find | `⌘G` | `Ctrl+G` |
| Previous match in Find | `⌘⇧G` or `Shift+Return` in the Find field | `Ctrl+Shift+G` |

Escape dismisses the frontmost control first. It cancels a bookmark edit before
closing the library, dismisses address suggestions before leaving the field,
and closes Find or tab overview before stopping a load on macOS.

On macOS, Command-click a bookmark or Favorite to open it in the background.
Add Shift to switch to it immediately. New tabs opened this way or from the
address field inherit the source tab’s private browsing mode. Option-click
a tab’s close button to keep that tab and close the others.

## Building

Install the [Day CLI](https://daybrite.dev/docs/tutorials/first-app), then:

```sh
day launch -t macos-appkit      # or ios-uikit, android-material, linux-gtk, windows-winui …
```

## Testing

The browser's rules (address classification, search engines, completion ranking, tab
placement and history grouping) live in `crates/netskip-model` with their unit tests:

```sh
cargo test --workspace
```

The dayscripts under `dayscript/` drive the app itself. They run against the pages in
`tests/fixtures/web/` rather than the network: `NETSKIP_FIXTURES=1` serves every address from
those files, generates a results page for any search, and answers search suggestion and favicon
requests from them.

```sh
day launch -t macos-appkit --env NETSKIP_FIXTURES=1 --script dayscript/browse.yaml
day launch -t macos-appkit --env NETSKIP_FIXTURES=1 --env NETSKIP_MEMORY_LIBRARY=1 --script dayscript/browser-actions.yaml
```

Downloads over real HTTP, HTTP sign-in and certificate errors need a server, which the fixture
pages cannot stand in for. `tests/server/duties_server.py` is one for the local machine, and
`tests/server/server.yaml` drives the app against it:

```sh
python3 tests/server/duties_server.py &
day launch --flavor dev -t ios-uikit --env NETSKIP_FIXTURES=1 --script tests/server/server.yaml
```

Use a disposable dev profile for the separate cookie test. It checks that a private tab
cannot read a regular tab's cookie on supported engines, then **clears the profile's
website data** and verifies that the cookie is gone.

```sh
day launch --flavor dev -t ios-uikit --env NETSKIP_FIXTURES=1 --script tests/server/privacy.yaml
```

## License

Net Skip is free software under the [GNU General Public License, version 2 or later](LICENSE.txt). The interface icons
under `resource/vectors/` other than `app_mark.svg` are
[Material Symbols](https://github.com/google/material-design-icons) by Google, under the
[Apache License 2.0](LICENSES/Apache-2.0.txt).

Net Skip is published by [The App Fair Project](https://appfair.org).
# Net-Skip

Original artwork and other app-owned resources, including translations, icons, audio, and data, are licensed under [Creative Commons Attribution-ShareAlike 4.0 International](https://creativecommons.org/licenses/by-sa/4.0/) (`CC-BY-SA-4.0`). Third-party resources retain their own licenses and attribution.

## Release dependency policy

Keep external pre-1.0 Day requirements at `"0.*"` and check in `Cargo.lock`. First-party crates
live in the workspace. Dependabot checks daily and proposes separate lockfile updates for
Day crates and other Cargo dependencies.

Pushes, pull requests, releases and App Fair submission rebuilds validate the crates.io lock
with `cargo metadata --locked` and use the matching published Day CLI. Nightly CI tests newly
published Day crates. A manual branch run can select Day main for a compatibility check.

Before tagging, stage the version or build-number change, run `git day-lock refresh`, review and
stage `Cargo.lock`, then run `git day-lock check`. Commits and pushes require the maintainer's
explicit permission. [Shared release policy and hook setup](https://github.com/daybrite/actions/blob/v1/README.md#app-release-dependencies)
