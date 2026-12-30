# Changelog

## [0.14.0] - 2026-12-30

- Make the README a working Wikipedia starter guide (#30)

## [0.13.0] - 2026-12-29

- Report Wikipedia refusals and retry delays and keep completed sections (#29)

## [0.12.0] - 2026-12-28

- Build typed MediaWiki proposals directly from parsed arguments (#28)

## [0.11.0] - 2026-12-26

- ci: report component size; update wasmtime to 50.0.5 (#25)
- README: give Wikipedia install steps that today's broker accepts (#26)
- Release from main, without a pull request (#27)

## [0.10.0] - 2026-12-15

### Changed

- `wikipedia page` reads a lead of up to 8,000 characters, so a Wikipedia introduction arrives whole.

## [0.9.0] - 2026-12-10

### Added

- `wikipedia section` accepts up to ten repeated `--section-index` flags and reads them from one resolved revision. For more than one index, set the broker's `mediawiki.section` HTTP request limit to 12. Batches report `truncated` when the output limit leaves sections unread.

## [0.8.2] - 2026-12-08

### Fixed

- wikipedia reads Wikipedia's errors array, so maxlag, rate limits, bad cursors and invalid queries get their own codes instead of upstream_error or parse_failed.
- wikipedia outline skips headings Wikipedia gives no section index, instead of failing the whole outline.
- A title Wikipedia rejects is reported as invalid_title instead of upstream_error.
- serde_json 1.0.157 clears RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659.

## [0.8.1] - 2026-12-06

- Update the SDK and test harness to Dekopon 0.106.0 and patched Wasmtime.

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.8.0] - 2026-10-08

### Changed

- Move to SDK and testkit 0.38.0. The authoritative owner setting `providerSettings.mediawiki.baseUrl` selects one wiki/language at a time, defaulting to `https://en.wikipedia.org`; use `https://fr.wikipedia.org` for French.
- Preserve configured prefixes when joining `/w/api.php`. Page and section links use the same base with `/w/index.php?title=…`; proxies must expose `/w/index.php` alongside `/w/api.php` under that prefix.
- Bind cursors to the configured base; restart pagination after upgrading or changing wikis.

### Removed

- Remove per-call `language` inputs, `--language` flags, and the guest Wikipedia language/host allowlist without aliases. Broker destination and credential policy remains authoritative.

## [0.7.0] - 2026-10-04

### Changed

- Move to Dekopon SDK and testkit 0.33.0 and HTTP client 1.1.0; preserve bounded read-only Wikipedia behavior and typed stdio.

## [0.6.0] - 2026-10-03

### Changed

- Move to provider SDK 0.31.0 with typed stdio streams; keep the `wikipedia` command word and bounded read-only Wikipedia behavior.
- Rename capability IDs to `mediawiki.search`, `mediawiki.page`, `mediawiki.outline`, `mediawiki.section`, and `mediawiki.links`.
- Test real-component conformance and broker denials; retain fixed-authority HTTPS positive fixture coverage on the native path pending a testkit fixture for the component.

## [0.5.0] - 2026-09-20

### Changed

- Move to provider SDK 0.18.0 and HTTP 1.1.0; no caller-facing behavior changes.
