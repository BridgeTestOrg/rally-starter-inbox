# Rally Webhook Inbox

Receives Rally partner booking events. One Cargo crate (axum) with subcommands.
Court data lives in `data/courts.json`.

## Requirements

Rust via rustup. The version is pinned in `rust-toolchain.toml`. rustup's
`cargo` must come first on your `PATH` (for example `~/.cargo/bin`) so that the
pinned toolchain applies; a system or Homebrew `cargo` ahead of it ignores
`rust-toolchain.toml`.

SQLite is compiled into the binary; no system SQLite or other database is needed.

## Settings

Settings are read once at start-up. Changing one requires a restart. Errors
name the setting but never print its value.

| Setting | Required | Default | Read by | Meaning |
|---|---|---|---|---|
| `PORT` | no | `3000` | `serve` | TCP port to listen on (`0` picks a free port). |
| `RALLY_DB_PATH` | yes | none | `serve`, `drain` | Path of a dedicated Rally SQLite database file. Created if missing; its parent folder must already exist. Do not point it at a database another application uses. |
| `RALLY_ADMIN_TOKEN` | yes, non-empty | none | `serve` | Bearer token for `GET /stats/daily`. Visible ASCII only (no spaces). |
| `RALLY_WEBHOOK_SECRET` | yes, non-empty | none | `serve` | Shared secret for partner webhook signatures. |
| `RALLY_NOW` | no | system clock | `serve`, `drain` | Fixes "now" to an RFC 3339 instant (for example `2026-03-09T12:00:00Z`) for the life of the process. All dates are UTC. |

`DATABASE_URL` is never read.

## Transport security

> **Warning:** `serve` speaks plain HTTP on `0.0.0.0`. In production, put it
> behind a trusted HTTPS reverse proxy that terminates TLS, or run it on a
> protected network. Never expose the listener directly to untrusted clients:
> the admin token and webhook traffic would cross the network in clear text.

The examples below use plain HTTP on `localhost` for local use only.

## Run

```bash
PORT=3000 \
RALLY_DB_PATH=./rally.db \
RALLY_ADMIN_TOKEN=local-admin-token-change-me \
RALLY_WEBHOOK_SECRET=local-webhook-secret-change-me \
RALLY_NOW=2026-03-09T12:00:00Z \
cargo run -- serve      # GET http://localhost:3000/health
```

`serve` checks every setting and creates or upgrades the database before it
listens. A missing or invalid setting, or a database it cannot open, prints one
line to stderr and exits `1` without listening.

## Daily stats

```bash
curl -H 'Authorization: Bearer local-admin-token-change-me' \
  'http://localhost:3000/stats/daily?date=2026-03-08'
```

`date` is a required UTC date, `YYYY-MM-DD`. The response lists all three
cities, always in this order:

```json
{
  "date": "2026-03-08",
  "cities": [
    {"city": "Highlands Ranch", "bookingsCreated": 0, "bookingsCancelled": 0},
    {"city": "Hoboken", "bookingsCreated": 0, "bookingsCancelled": 0},
    {"city": "Santa Monica", "bookingsCreated": 0, "bookingsCancelled": 0}
  ]
}
```

Zeros mean no counts have been recorded for that date yet, not that no
bookings happened. Counts appear only after events are received and processed
(see the two sections below).

Errors are JSON, `{"error":"<code>"}`:

- `401 unauthorized`: the `Authorization` header is missing, is not
  `Bearer <token>` (the scheme is case-insensitive, followed by exactly one
  space), the token is wrong, or the header is sent more than once. This is
  checked first, so an unauthenticated request never learns whether its date
  was valid.
- `400 invalid_date`: after authentication succeeds, `date` is missing, empty,
  repeated (`date=2026-03-08&date=2026-03-09`), badly encoded, not exactly
  `YYYY-MM-DD`, or not a real calendar date. Other query keys are ignored.
- `500 database_error`: the database could not be read.

## Drain

```bash
RALLY_DB_PATH=./rally.db cargo run -- drain --limit 100
```

`drain` is a one-shot command (`--limit` defaults to `100` and must be at
least `1`). For now it is a stub: it creates or upgrades the database, then
processes no events, prints `{"error":"not_implemented"}` on stdout and
`drain is not implemented yet` on stderr, and exits `1`. A missing
`RALLY_DB_PATH` prints `{"error":"config_error"}` and a database it cannot
open prints `{"error":"database_error"}`, both exiting `1`. An invalid
`--limit` is a usage error (exit `2`, stderr only).

## Receiving events

```bash
BODY='{"eventId":"evt_123","type":"booking.created","city":"Hoboken","occurredAt":"2026-03-08T23:59:30Z"}'
SIG=$(printf '%s' "$BODY" | openssl dgst -sha256 -hmac local-webhook-secret-change-me | sed 's/^.* //')
curl -X POST http://localhost:3000/webhooks/bookings \
  -H "X-Rally-Signature: sha256=$SIG" --data-binary "$BODY"
```

`POST /webhooks/bookings` receives one booking event. The body is a JSON
object of at most 16 KiB (16,384 bytes) with these fields; extra fields are
allowed and kept:

- `eventId`: a non-empty string. One event id is stored at most once.
- `type`: a non-empty string. Any type is stored; only `booking.created` and
  `booking.cancelled` are counted later.
- `city`: exactly one of `Highlands Ranch`, `Hoboken`, `Santa Monica`.
- `occurredAt`: an RFC 3339 timestamp, stored as sent.

The request must carry exactly one `X-Rally-Signature: sha256=<hex>` header,
where `<hex>` is the HMAC-SHA256 of the exact body bytes with
`RALLY_WEBHOOK_SECRET` (upper- or lower-case hex). No `Content-Type` is
required. Checks run in this order, and a refused request stores nothing:

| Status | Body | Meaning |
|---|---|---|
| `202` | `{"status":"accepted"}` | New event, stored. |
| `200` | `{"status":"duplicate"}` | This `eventId` was already stored with the same bytes; nothing changed. |
| `413` | `{"error":"payload_too_large"}` | The body is over 16 KiB (checked first, whatever the signature). |
| `400` | `{"error":"invalid_payload"}` | The body could not be read, or, after the signature check, is not a valid event. |
| `401` | `{"error":"invalid_signature"}` | The signature header is missing, repeated, malformed or wrong. |
| `409` | `{"error":"event_conflict"}` | This `eventId` was already stored with different bytes; the stored event is kept. |
| `500` | `{"error":"database_error"}` | The event could not be stored. |

An event is stored before `202` is sent. `202` and `200` both mean the event
was delivered; neither means it has been counted yet (see `drain` below).
Retry network failures, timeouts and `500 database_error` with backoff,
sending the identical body bytes. Do not retry any `4xx` response unchanged.

## Processing events (drain)

```bash
RALLY_DB_PATH=./rally.db rally-inbox drain [--limit N]
```

`drain` is a one-shot command: it processes up to `N` stored, unprocessed
events (default `100`; `N` must be a whole number of at least `1`), prints one
line of JSON and exits. It has no loop or timer. Run it by hand or from an
outside scheduler (for example cron).

Settings: `RALLY_DB_PATH` (required) and `RALLY_NOW` (optional RFC 3339
instant, used as the processed time). Events are taken in the order they were
received. `booking.created` and `booking.cancelled` add one to that city's
count for the **UTC** date of the event's `occurredAt` (the machine's time
zone never matters); any other type is marked ignored and counts nothing.

On success it prints, and exits `0`:

```json
{"processed":5,"ignored":1,"remaining":0}
```

`processed` includes the `ignored` events, so this line means four counted and
one ignored. `remaining` is the number of unprocessed events left, measured
inside the run's own transaction. Key order and whitespace may vary.

On failure it prints one of these and exits `1`:

- `{"error":"config_error"}`: `RALLY_DB_PATH` is missing or `RALLY_NOW` is
  invalid.
- `{"error":"database_error"}`: the database could not be opened, read or
  written, including a run that waited longer than the 5000 ms busy timeout
  for another run's lock.
- `{"error":"invalid_stored_event"}`: a stored event has an `occurredAt` that
  is not a valid RFC 3339 instant.

An invalid `--limit` (for example `0` or `abc`) is a usage error: exit `2`,
nothing on stdout, nothing processed.

Each run is one SQLite `BEGIN IMMEDIATE` transaction, so a failed run keeps
nothing and its events are processed by a later run. Overlapping runs wait for
each other; an event is never counted twice and never lost.

## Test

```bash
cargo test --locked
```
