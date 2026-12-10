# Date.parse

## Original call sites

- `contract/file-contracts.ts:264`, `contract/agent-cli-update.ts:78`, and
  `contract/usage.ts:292` validate arbitrary strings with `Date.parse`; successful
  validation is not a requirement that the string itself be canonical.
- `contract/usage.ts:115-116,166,171-172` supplies explicit UTC midnight.
  The day validator also compares the UTC day on round trip, which rejects
  normalized invalid dates. `contract/preambles.ts:275-278` uses
  `new Date(string)` and returns the canonical ISO string.

## Observed on Bun 1.4.3

A probe compared `Date.parse(s)` with `new Date(s).getTime()` for 34 inputs,
both in UTC and America/New_York. They agreed for every input.

| Input | ISO result in UTC, or rejection |
| --- | --- |
| `2024`, `2024-2`, `2024-2-3` | January 1, February 1, and February 3 at midnight. The first is UTC even in New York; the latter two are local. |
| `2024-02-03`, ` 2024-02-03 ` | February 3 midnight in UTC mode; in New York the unspaced form is still UTC, the spaced form is local (05:00Z). |
| `2/3/2024`, `02/03/04`, `2024/02/03`, `03 Feb 2024` | February 3, using 2004 for the two-digit year. The tested forms without a zone are local. |
| `Sat, 03 Feb 2024 12:34:56 GMT` | `2024-02-03T12:34:56.000Z`. |
| `2024-02-03 12:34:56` or `2024-02-03T12:34:56` | Same local time; 17:34:56Z in New York. |
| `2024-02-03T12:34:56+0230`, with `+02` instead | 10:04:56Z; `+02` rejects. |
| `2024-02-03T12:34:56.123456Z` | Fractions truncate to `.123Z`, not round. |
| `2024-2-3T00:00:00Z`, ` 2024-02-03T00:00:00Z ` | Both reject. Do not trim blindly before parsing. Lowercase `z` alone is accepted. |
| `2024-02-30`, `2024-02-30T00:00:00Z`, `2023-02-29`, `2024-02-32` | March 1 for the first three; day 32 rejects. The usage day validator's round-trip comparison distinguishes these. |
| `2024-02-03T24:00:00Z`, `...T24:01:00Z`, `...T23:59:60Z` | Next midnight; latter two reject. |
| `0`, `12`, `13`, `49`, `50`, `20240203` | 2000-01-01, 2001-12-01, invalid, 2049-01-01, 1950-01-01, invalid. Accepted forms are local. |
| `+275760-09-13T00:00:00.000Z` and one ms later | 8,640,000,000,000,000 ms; the next ms rejects. |

## Rust port

An RFC 3339 parser alone would reject valid original inputs. Keep canonical
UTC validation (parse then exact ISO comparison) separate from general
Date.parse acceptance. Use `garcon_js::parse_iso_timestamp` for timestamps
Garcon writes itself and for canonical validation, and the shared
`garcon_js::date_parse` where a boundary or its corpus accepts other
Date.parse forms. Model local time independently of the injected wall clock.
No native legacy parser was verified in this probe. Sources: original
call sites, the pinned runtime, and
[ECMAScript Date.parse](https://tc39.es/ecma262/#sec-date.parse).

## Time zone data

`garcon-js` uses bundled IANA tzdb 2026b for offsets and transitions; Bun
1.4.3 uses ICU. Following current IANA data is accepted under
ADR-028. A comparison of 597 zones found these differences:

- `America/Vancouver` and `Canada/Pacific` from 2026-11-01T09:00Z:
  tzdb follows British Columbia's permanent UTC-7; Bun 1.4.3 returns UTC-8
  through the winter.
- `Asia/Gaza` and `Asia/Hebron` around 2025-03-29.
- Offsets differ for 164 zones in 1900 and 36 in 1950. For example,
  `Europe/Amsterdam` at `1900-01-01T00:00Z` is 00:19:32 in tzdb and
  00:00:00 in Bun.

The discrepancy can change usage day buckets, the
`{{current_date_local}}` template token, and offset-less timestamp parsing.
Recordings in affected zones at affected instants will differ; use a zone
with matching transition data for parity recordings.

When `TZ` is unset, the host's detected IANA zone name is cached on first
use, falling back to UTC if unavailable. IANA names are case-insensitive,
but the additional ICU aliases for the process default require their exact
case: Bun accepts `PST` and `IST`, not `pst`, `pSt`, `ist`, or `iSt`.
