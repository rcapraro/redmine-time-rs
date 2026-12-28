<div align="center">

<img src="assets/app-icon.png" alt="RedmineTime icon" width="128" height="128">

# RedmineTime

**Log your time in Redmine month by month, and import your Lucca absences.**

[![CI](https://github.com/rcapraro/redmine-time-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/rcapraro/redmine-time-rs/actions/workflows/ci.yml)
[![Download](https://img.shields.io/badge/download-DMG-6d28d9)](https://github.com/rcapraro/redmine-time-rs/releases/latest)
[![macOS 11+](https://img.shields.io/badge/macOS-11%2B-000000?logo=apple)](#install)
[![Rust 1.100](https://img.shields.io/badge/Rust-1.100-b7410e?logo=rust)](rust-toolchain.toml)
[![GPUI](https://img.shields.io/badge/UI-GPUI-2f6feb)](https://www.gpui.rs)
[![Changelog](https://img.shields.io/badge/changelog-cocogitto-e05735)](CHANGELOG.md)
[![Conventional Commits](https://img.shields.io/badge/commits-conventional-fe5196?logo=conventionalcommits&logoColor=white)](https://www.conventionalcommits.org)

<img src="docs/screenshots/month-light.png" alt="The detailed view: week progress on the left, the entries of each day in the middle, the entry form on the right" width="860">

</div>

## Features

- **The whole month at a glance.** Hours logged against hours expected, a progress bar per week, and a status per day:
  complete, missing hours, or over the daily hours.
- **Fast entry.** Project, issue and activity are searchable from the keyboard; hours are checked against the daily
  hours; the form shows what is already logged on the chosen day. Copy an entry, repeat the last working day, or
  duplicate an entry over a range of working days.
- **Month view.** A calendar of the month with a chip per entry, coloured by project. Pick working days by click,
  drag or Shift-click to log one entry on each of them, limited to the hours each day has left.
- **Bulk edit.** Select several entries and change their project, issue, activity, hours or comment in one go; only
  the fields you switch on change.
- **Lucca absences.** Sign in to Lucca, map each leave type to a Redmine issue once, and import your leaves: the app
  lists what it creates, replaces or deletes before writing anything.
- **Log time for a colleague.** Administrators pick a user by name or login, accents ignored.
- **36 themes**, light and dark, in French or English, with text contrast kept to WCAG AA.
- **Updates.** The app checks for a new release at launch and every 24 hours, and links to its download. Check manually
  from Settings, next to the version number. Settings also links to the GitHub project.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/month-calendar.png" alt="The month view: a calendar with a chip per entry"></td>
    <td width="50%"><img src="docs/screenshots/month-range.png" alt="Days picked in the month view, with the entry form open on them"></td>
  </tr>
  <tr>
    <td align="center">Month view: a chip per entry, coloured by project</td>
    <td align="center">Days picked by drag: one entry per working day</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/bulk-edit.png" alt="Bulk edit dialog"></td>
    <td width="50%"><img src="docs/screenshots/user-search.png" alt="Searching a colleague in the user menu"></td>
  </tr>
  <tr>
    <td align="center">Bulk edit: only the fields switched on change</td>
    <td align="center">Logging time for a colleague</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/month-dark.png" alt="The detailed view in dark mode"></td>
    <td width="50%"><img src="docs/screenshots/celebration.png" alt="The month-completed animation"></td>
  </tr>
  <tr>
    <td align="center">Dark mode</td>
    <td align="center">A completed month</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/help.png" alt="The help window"></td>
    <td width="50%"><img src="docs/screenshots/update.png" alt="The update dialog"></td>
  </tr>
  <tr>
    <td align="center">Searchable help and keyboard shortcuts</td>
    <td align="center">Release notes of a new version</td>
  </tr>
</table>

## Install

1. Download `RedmineTime-<version>.dmg` from the [latest release](https://github.com/rcapraro/redmine-time-rs/releases/latest).
2. Open it and drag **RedmineTime** into **Applications**. The app runs natively on Apple silicon and Intel Macs, from
   macOS 11.
3. The app is not notarized by Apple, so macOS asks to confirm its first launch: open it once, then choose
   **System Settings › Privacy & Security › Open Anyway**. In a terminal,
   `xattr -dr com.apple.quarantine /Applications/RedmineTime.app` does the same.

On Windows (x64), from the same release:

- `RedmineTime-<version>.msi` installs the app in `Program Files` with a Start menu shortcut, and needs administrator
  rights.
- `RedmineTime-<version>-windows-portable.zip` holds `RedmineTime.exe`, which runs without installing. Settings still go
  to the registry and the Lucca session to the Windows Credential Manager.

Neither is signed, so SmartScreen asks to confirm the first launch: **More info › Run anyway**. The Lucca sign-in
window needs the WebView2 runtime, which Windows 11 includes.

Linux builds are not produced yet.

## Setup

Open **Settings** (the gear in the top bar):

- **Redmine address** and **API key**. The key is on your Redmine page **My account › API access key**.
- **Language** and **theme**; Pack Solutions comes in light and dark, the other themes set their own mode.
- **Daily hours** (6 to 7.5) and **non-working days**, which every total, percentage and date arrow takes into account.

Settings are stored in `~/Library/Preferences/com.ps.redmine.plist`. The Lucca session is kept in the macOS keychain
(service `RedmineTime`, account `lucca-session`); **Sign out** in the Absences window removes it.

## Development

Requirements: macOS with the Xcode command-line tools, and [rustup](https://rustup.rs). The toolchain is pinned in
`rust-toolchain.toml` and installs itself on the first build. Shaders compile at launch (`runtime_shaders`), so the
full Xcode is not needed.

```bash
cargo run                                              # the app, with your settings
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

To run the app without a Redmine server or a Lucca account, and without touching your settings or keychain:

```bash
cargo run --example fake_redmine -- 8089     # in-memory Redmine, logs every request
cargo run --example fake_lucca -- 8090       # signs in without a form, serves a few leaves and a public holiday
REDMINE_TIME_PREFERENCES_NODE=com/ps/redmine-trial \
REDMINE_URL=http://127.0.0.1:8089 REDMINE_API_KEY=any \
REDMINE_TIME_LUCCA_URL=http://127.0.0.1:8090 cargo run
```

With `REDMINE_TIME_LUCCA_URL` set, the Lucca session stays in memory. `cargo run --example lucca_sign_in -- URL` opens
only the sign-in window and prints what it accepted; `show_config` prints the loaded settings with the API key masked;
`probe_redmine` makes read-only calls to the configured server.

`cargo build --release` takes about 3 minutes from clean: the release profile uses fat LTO and one codegen unit, which
bring the binary from 38.5 MB to 23 MB. `scripts/package-macos.sh` builds the universal `RedmineTime.app` and its DMG
in `target/dist`; `TARGETS=aarch64-apple-darwin scripts/package-macos.sh` builds for Apple silicon only.

### Project layout

| Path | Contents |
| --- | --- |
| `src/domain/` | Business rules with no UI: hours, working days, month progress, entry form rules, day copy, bulk edits. |
| `src/redmine/`, `src/http.rs` | The Redmine REST client behind a `Transport` trait; tests use a fake transport. |
| `src/lucca/` | Lucca client, people matching, the absence import plan, the keychain session and the sign-in window. |
| `src/config/` | Settings in the Java Preferences format (macOS plist, Linux XML, Windows registry). |
| `src/i18n/` | French and English texts. |
| `src/update.rs` | The check for a newer GitHub release. |
| `src/ui/` | GPUI views. `ui/main_view/journey_tests.rs` drives the main window with keystrokes against a fake Redmine and a fake Lucca. |
| `packaging/`, `scripts/`, `cog.toml` | The app bundle's `Info.plist`, the packaging script, and the changelog template and release settings. |

### UI toolkit

The app is built on [GPUI](https://www.gpui.rs) and [GPUI Kit](https://github.com/longbridge/gpui-kit) 0.13. GPUI Kit
pins its own GPUI, published as `gpui-pre` 0.3.16; `Cargo.toml` names it `gpui`, so both must be upgraded together.
`ui/kit.rs` gives the kit the app's palette, and makes a kit `Select` open on Tab with its first item highlighted and
search what is typed on a closed list.

The window's root is the kit's `Root`, which the kit's tooltips need. Icons are the kit's Lucide set: `ui/assets.rs`
adds the few the kit does not bundle by default, so an icon missing there renders blank. The date field keeps the app's
own picker, since the kit's calendar has no French texts.

`ui/theme.rs` derives the semantic colours from the kit theme in use, darkened or lightened where a theme falls short
of WCAG AA contrast (4.5:1 for text, 3:1 for the accent). In a dark theme the window is no darker than #121212, and
panels, cards, then menus and dialogs step up in lightness. The file also holds the radii and a five-step type scale
(`caption`, `body`, `heading`, `title`, `display`). The 36 themes of `ui/themes/` are the 21 files of the
[GPUI Kit repository](https://github.com/longbridge/gpui-kit/tree/main/themes), copied unchanged and listed in
`THEME_FILES` in `ui/kit.rs`; they name their authors but carry no licence of their own.

The window adapts to its width: from 1100 px the form sits beside the list; from 820 px the form is narrower; below
that, a switch shows the list or the form, and the header buttons keep only their icons.

### Lucca sign-in

GPUI has no web view, so the app runs its own executable with `--lucca-login` as a helper process: a wry window on the
system web engine that reports the session cookies on stdout. The session is stored in the java-keyring format, under
service `RedmineTime`, account `lucca-session`.

## Releasing

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org): the CI runs `cog check`, which fails
on any commit of the history that does not, and `cog install-hook commit-msg` makes git refuse such a message locally.
[cocogitto](https://docs.cocogitto.io), configured in `cog.toml`, computes the versions, `CHANGELOG.md` and the release
notes from these commits: features, bug fixes, performance, refactoring and documentation, by scope. The CI prints the
notes the next release would get.

To publish a version, on an up-to-date `main` with a clean working tree:

```bash
cog bump --auto              # feat → minor, fix → patch, breaking change → major; the first release: --version 1.0.0
git push origin main vX.Y.Z  # the tag that cog bump printed
```

`cog bump` sets the version in `Cargo.toml` and `Cargo.lock`, adds its section to `CHANGELOG.md`, and commits and tags
the result. The [Release workflow](.github/workflows/release.yml) checks the commits, and that the tag matches
`Cargo.toml` and `CHANGELOG.md`, builds the universal DMG, and publishes the GitHub release with the commits since the
previous tag as its notes. The app shows these notes when it offers the update. `cog bump --auto --pre "beta.*"` gives
a tag such as `v1.2.0-beta.1`, which publishes a pre-release that the in-app update check does not offer. Run by hand,
the workflow only builds the DMG and the notes, kept as artifacts of the run.
