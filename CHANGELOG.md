# Changelog

All notable changes to `alerts-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## Unreleased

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
