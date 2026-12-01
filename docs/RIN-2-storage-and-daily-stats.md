# RIN-2: Storage and empty daily stats

Part of the Rally Webhook Inbox epic (RIN-1). This is the first of three
children. It lays the shared ground that RIN-3 (receiving events) and RIN-4
(`drain`) build on in parallel.

## What changed and why

The starter crate served only `GET /health`. This change adds:

- **SQLite storage** (`rusqlite`, bundled), with one schema-v1 migration and a
  published stored-row contract, so later children add no tables or columns.
- **Settings** for both commands, read once at start-up and failing closed.
- **One clock** (`RALLY_NOW` or the system clock, always UTC), the only place
  the crate reads the time.
- **Every HTTP error code** the epic uses, so RIN-3 does not edit `error.rs`.
- **Authenticated `GET /stats/daily`**, which reads per-city counts for one UTC
  date and shows zeros until `drain` records counts.
- **A CLI skeleton**: `serve` works; `drain` creates the database and then
  exits `1` with `{"error":"not_implemented"}`.

No webhook handler and no counting code is added.

## How it works

| Module | Role |
|---|---|
| `src/clock.rs` | `Clock::{System, Fixed}`; `from_rally_now` parses RFC 3339 and normalizes to UTC; `now_rfc3339()` always ends in `Z`. |
| `src/config.rs` | `ServeConfig` / `DrainConfig` with `from_lookup` (testable) and `from_env`. `ConfigError` names the setting, never the value. |
| `src/db.rs` | `connect` (busy timeout 5000 ms, WAL checked and its pragma alone retried on an immediate `SQLITE_BUSY` within one 5000 ms budget, `synchronous = FULL`, foreign keys on, no parent folders created); `init` (one `BEGIN IMMEDIATE` transaction; applies v1 below `user_version` 1, no-op at 1, error above 1); `SCHEMA_V1` with the stored-row contract as its doc comment; `INSERT_EVENT_SQL`. |
| `src/cities.rs` | `CITIES` (name order) and `is_known_city`. |
| `src/error.rs` | `ApiError` → `{"error":"<code>"}` for 401/400/413/409/500 codes. |
| `src/stats.rs` | `daily` handler and `read_daily`. |
| `src/lib.rs` | `AppState` (from `ServeConfig`, no cache) and `app(state)`. |
| `src/main.rs` | `serve` and `drain --limit N` (N ≥ 1, default 100). |

### Stats request order

1. **Auth**: exactly one `Authorization` header, `Bearer` (ASCII
   case-insensitive), one space, then the untrimmed token compared with
   `subtle::ConstantTimeEq`. Any failure → `401 unauthorized`, before the
   query is looked at.
2. **Date**: the query must decode strictly (well-formed percent escapes,
   UTF-8) and deserialize to a single `date`; unknown keys are ignored. The
   value must be ten ASCII bytes `YYYY-MM-DD` and a real calendar date. Any
   failure → `400 invalid_date`.
3. **Read**: in `spawn_blocking`, `db::connect` + one parameterized `SELECT`
   on `daily_city_counts`; all three cities are returned in order, zero where
   no row exists. Database or task failure → `500 database_error`.

### Start-up

- `serve`: settings → `db::init` → bind `0.0.0.0:PORT`. A settings or database
  failure prints one stderr line and exits `1` before binding.
- `drain`: settings (`{"error":"config_error"}`, exit 1) → `db::init`
  (`{"error":"database_error"}`, exit 1) → `not_implemented()` on its own line.

## Seams for later children

- `src/lib.rs`: `// pub mod webhooks;` and `// .merge(webhooks::router())`
  (RIN-3), `// pub mod drain;` (RIN-4).
- `src/main.rs`: the `not_implemented()` line in `run_drain` (RIN-4).
- `README.md`: the placeholder lines under `## Receiving events` (RIN-3) and
  `## Processing events (drain)` (RIN-4).
- `tests/drain_stub.rs`: planted placeholder RIN-4 may delete.
- `tests/common/mod.rs`: shared helpers (`TestDb`, `test_state`, `send`,
  `run_bin`, `EventRow`, `insert_event_row`, `stats`).

## Configuration and database impact

New settings: `RALLY_DB_PATH` (required), `RALLY_ADMIN_TOKEN` and
`RALLY_WEBHOOK_SECRET` (required for `serve`), `RALLY_NOW` (optional); `PORT`
unchanged. New dependencies: `rusqlite` 0.43 (bundled), `time` 0.3 (no
`local-offset`), `subtle` 2.6, `serde` 1; dev `tempfile` 3. The database file
gets `user_version = 1` with tables `events` and `daily_city_counts` and the
partial index `events_unprocessed`.

## Validation

```bash
cargo test --locked
RALLY_DB_PATH=./rally.db RALLY_ADMIN_TOKEN=t RALLY_WEBHOOK_SECRET=s cargo run -- serve
curl -H 'Authorization: Bearer t' 'http://localhost:3000/stats/daily?date=2026-03-08'
```
