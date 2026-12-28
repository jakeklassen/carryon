# Carryon

Saves Claude Code and Codex sessions to a place you choose, and lets you continue them on
any of your machines. Early work: nothing is saved or moved until you say so.

- [docs/DESIGN.md](docs/DESIGN.md): how it works and why.
- `mise run run`: the app, and the helpers it installs on hosts. Set
  `CARRYON_DATA_DIR` to try it with separate settings.
- `mise run check`: formatting, Clippy, the docs and the tests. `mise run deny`:
  advisories, licences and sources of the dependencies.

## Installing

From the [latest release](https://github.com/jakeklassen/carryon/releases/latest):

- **Windows**: run `Carryon-win-Setup.exe`. It isn't signed, so Windows asks
  first: **More info**, then **Run anyway**.
- **Mac** (Apple silicon): unzip `Carryon-osx-Portable.zip` and move Carryon to
  Applications. It isn't signed by a known developer, so macOS blocks it the
  first time. Allow it in System Settings, under Privacy & Security.

Installed copies update themselves: once a new release is downloaded, the window
and the tray menu offer to restart into it.

## Releases

On every push to `main`, [release-plz](https://release-plz.dev) keeps a Release PR
up to date with the next version and its changelog. Merging it builds the
packages, checks that installing and updating them works, and publishes them.

To try a release before publishing it, run the **Builds** workflow. To try
updating to one, point an installed copy at a folder of packages with
`CARRYON_UPDATE_SOURCE`.
