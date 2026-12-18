# Changelog

All notable changes to `alerts-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## 0.2.1 - 2026-12-18

### Added

- `Owners::exists(&ModelRef)` is public: whether an owner is a registered type whose row exists
  and isn't trashed. Crates that read an owner from their own rows ask it before they run alerts
  for it, so a trashed or deleted owner is skipped instead of failing with `InvalidOwner`.

## 0.2.0 - 2026-12-17

### Changed

- Builds on Laravel Rust 0.4 (`laravel-rust = "0.4"`) and the 0.2 roundly crates.
- **Breaking:** with `ulid-keys`, `OwnerId` is `laravel::str::Ulid` (the toolkit's `LowerUlid` is gone).
  It still binds, stores and prints lower case, as PHP's `HasUlids` writes it; a mixed-case owner key
  stays refused (now pinned).

## 0.1.0 - 2026-12-16

### Added

- Health checks as trait objects under string keys, `InlineCheck` closures and the built-in
  database, cache, queue, storage and HTTP ping checks, with the PHP twin's keys, meta and
  translated messages (en, sk).
- Per-owner schedules with cron frequencies, throttles, flap gates (`fail_after`,
  `recover_after`), timeouts, tags, channels per escalation level and escalation tiers; one live
  schedule per `unique_by` identity, adoption of legacy rows and reconfiguring.
- The run pipeline: run history, one open alert per row, recovery, escalation events and mail
  through the owner's `AlertOwner` recipients, rate limited per check, recipient and row.
- Maintenance silences by key, tag or `*`, global or per owner, with retention.
- `HealthReport` with uptime and p95 latency, `alerts:status`, `alerts:list`, `alerts:check`,
  `alerts:perform-health-checks`, `alerts:prune-runs`, `alerts:prune-silences`, the scheduler
  wiring and the opt-in `/health` endpoint.
- `HealthCheckFailed`, `HealthCheckRecovered` and `HealthCheckEscalated` events, the
  `HealthCheckJob`, the `HasHealthChecks` host trait and the in-memory `HealthFake`.
- UUID and ULID owner keys behind the `uuid-keys` / `ulid-keys` features (`OwnerId`,
  `owner_key_type()`, `ALERTS_KEY_TYPE=uuid|ulid`).
- `ModelRef`, `RefKey`, `async_trait` and the enums' `Helpers` trait re-exported at the crate root.

### Changed

- Builds on Laravel Rust 0.3 (`laravel-rust = "0.3"`); migrations take 0.3's `Transaction`.
- With `ulid-keys`, owner keys are the toolkit's `LowerUlid`: `notifiable_id` is bound and stored
  lower case, as PHP's `HasUlids` writes it, so rows the PHP twin wrote match on PostgreSQL and
  SQLite.
- `AlertOwner` now requires `SoftDeletable` (re-exported from the toolkit). A trashed owner is no
  owner: its rows fail the alert step with `InvalidOwner` and `alerts:check --notifiable` doesn't find
  it, as PHP's `notifiable` relation and `query()->find()` under `SoftDeletes`.

### Fixed

- A throttle of 0 attempts notifies nobody instead of panicking, and a huge `decay_minutes` is
  clamped.
- The notification throttle is spent only after a successful delivery, so a failed send is
  retried on the next failing run.
- A prune window reaching back before 1970 prunes nothing instead of panicking.
- A tick that runs into the next minute no longer queues a row the next tick queues again
  (`HealthCheck::is_due_at`).
- `health()` and the manager's database calls return an error outside a running app instead of
  panicking.
- Owner keys are canonical integers only: `05`, `+5` and ` 5` no longer reach another owner's
  row.
- `QueueCheck` without `on_queue` reads the connection's default queue (`DB_QUEUE`,
  `REDIS_QUEUE`, …) instead of `default`.
- A run that overlaps an unmonitor of its row no longer opens (and mails about) a new alert on the
  removed row.
- A throttle above `u32::MAX` attempts notifies (it was silently never delivered), and a
  `decay_minutes` of 0 throttles nothing, as in PHP (it was a one-minute throttle).
- A check's stored `exception` name is `Error` for an `io::Error` (not its `Custom`/`Os` variant),
  and an error whose `Debug` is its message no longer leaks that message's first word.
- UUID / ULID owner keys match in either case: silences, `unique_by` schedule identities, row
  ownership and the fake's owner scopes no longer split one owner in two (identity hashes read the
  key lower case, as PHP does).
- `HealthFake` reports the open alert's `last_alert_at`, and its runs fail with `InvalidOwner` for an
  owner type that isn't registered, as the real pipeline does.
