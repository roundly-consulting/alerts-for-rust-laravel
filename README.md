<!-- roundly-hero:start -->
<p align="center">
  <a href="https://roundly-consulting.com/open-source/docs/alerts-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=alerts-for-rust-laravel">
    <img src="https://raw.githubusercontent.com/roundly-consulting/alerts-for-rust-laravel/main/art/hero.png" alt="Alerts for Rust Laravel — Roundly open source" width="100%">
  </a>
</p>
<!-- roundly-hero:end -->

<!-- roundly-badges:start -->
<p align="center">
  <a href="https://crates.io/crates/alerts-for-rust-laravel"><img src="https://img.shields.io/crates/v/alerts-for-rust-laravel?style=flat-square&label=release" alt="Latest release"></a>
  <a href="https://docs.rs/alerts-for-rust-laravel"><img src="https://img.shields.io/docsrs/alerts-for-rust-laravel?style=flat-square&label=docs.rs" alt="docs.rs"></a>
  <a href="https://github.com/roundly-consulting/alerts-for-rust-laravel/actions/workflows/run-tests.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/alerts-for-rust-laravel/run-tests.yml?branch=main&style=flat-square&label=tests" alt="Tests"></a>
  <a href="https://github.com/roundly-consulting/alerts-for-rust-laravel/actions/workflows/lint.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/alerts-for-rust-laravel/lint.yml?branch=main&style=flat-square&label=lint" alt="Lint"></a>
  <a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/donate-support%20our%20open%20source-F24E29?style=flat-square&logo=stripe&logoColor=white" alt="Donate"></a>
  <a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/patreon-become%20a%20patron-F96854?style=flat-square&logo=patreon&logoColor=white" alt="Patreon"></a>
  <a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=alerts-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=flat-square&logo=bitcoin&logoColor=white" alt="Crypto"></a>
</p>
<!-- roundly-badges:end -->

# Alerts for Rust Laravel

Health checks with alerting: built-in database, cache, queue, storage and HTTP checks, per-owner
schedules, flap gates, escalation tiers, maintenance silences, run history, uptime reports and a
`/health` endpoint. The Rust twin of
[alerts-for-laravel](https://github.com/roundly-consulting/alerts-for-laravel), on the same
tables and wire formats.

## Installation

Requires Rust 1.99 and Laravel Rust 0.4.

```bash
cargo add alerts-for-rust-laravel
```

The crate's `sqlite`, `postgres` and `mysql` features are for its standalone builds, tests and
docs.rs only: your app's own `laravel-rust` driver feature (`database-postgres`, `database-mysql`
or `database-sqlite`) completes the build.

## Usage

Register the checks and the owner model with the provider, and let the owner decide who gets
notified:

```rust
use alerts_for_rust_laravel::{
    AlertOwner, AlertsServiceProvider, DatabaseCheck, HasHealthChecks, HttpPingCheck, ReportScope, SoftDeletable,
    async_trait, health,
};

#[async_trait]
impl AlertOwner for Team {
    type Recipient = User;

    async fn alert_recipients(&self, _group: Option<&str>) -> laravel::Result<Vec<User>> {
        User::query().filter(User::team_id.eq(self.id)).get().await
    }
}

impl HasHealthChecks for Team {}
impl SoftDeletable for Team {} // or `const DELETED_AT` for a soft-deleted model

providers.add(
    AlertsServiceProvider::new()
        .check(DatabaseCheck::default())
        .check(HttpPingCheck::new("https://api.example.com").timeout(5).slower_than(800))
        .owner::<Team>(),
);
```

Monitor a check for that owner: a failure opens an alert and mails the team, a recovery closes
it.

```rust
team.monitor_check("http_ping_check").await?
    .every_five_minutes()
    .fail_after(3)                                    // open an alert only after 3 failures in a row
    .save().await?;

team.health().run("http_ping_check").await?;         // or run it now: a CheckResult
health().await?.report(ReportScope::new()).await?.is_healthy(); // across every scheduled check
```

<!-- roundly-docs:start -->
## Documentation

The full documentation (configuration, every feature and its API, and testing) lives on our
website: **[roundly-consulting.com/open-source/docs/alerts-for-rust-laravel](https://roundly-consulting.com/open-source/docs/alerts-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=alerts-for-rust-laravel)**

Release notes are in [CHANGELOG.md](CHANGELOG.md). To contribute, see the
[contributing guide](https://github.com/roundly-consulting/.github/blob/main/CONTRIBUTING.md).
<!-- roundly-docs:end -->

<!-- roundly-support:start -->
## Support our work

This crate is free and open source, built and maintained by
[Roundly Consulting](https://roundly-consulting.com/open-source?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=alerts-for-rust-laravel).
If it saves you time, please consider supporting our open-source work — a one-time donation, a
monthly pledge on Patreon or a crypto donation helps fund maintenance, new features and new
packages.

<a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/Donate-Support%20Roundly%20open%20source-F24E29?style=for-the-badge&logo=stripe&logoColor=white" alt="Donate to Roundly open source"></a>
<a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/Patreon-Become%20a%20patron-F96854?style=for-the-badge&logo=patreon&logoColor=white" alt="Become a patron on Patreon"></a>
<a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=alerts-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/Crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=for-the-badge&logo=bitcoin&logoColor=white" alt="Donate crypto: BTC, ETH, BNB or SOL"></a>
<!-- roundly-support:end -->

## License

The MIT License (MIT). See [LICENSE.md](LICENSE.md).
