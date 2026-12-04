//! The service provider: config, translations, the API, the check and owner registries, the
//! schedule, migrations, commands and (opt-in) the health endpoint.

use std::fmt;
use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::embed::Embedded;
use laravel::foundation::ServiceProvider;
use laravel::time::ToSpan;
use package_toolkit_for_rust_laravel::translation;

use crate::NAMESPACE;
use crate::check::{Check, Checks};
use crate::config::AlertsConfig;
use crate::contract::HealthApi;
use crate::error::AlertsError;
use crate::manager::HealthManager;
use crate::owner::{AlertOwner, Owners};

static LANG: Embedded = laravel::embed!("resources/lang");

laravel::db::migrations!(fn migrations = "database/migrations");

type OwnerRegistration = Arc<dyn Fn(&Owners) + Send + Sync>;

/// Registers the package. Add the checks it runs, the host models that own them and, when the
/// application serves it, the health endpoint:
///
/// ```ignore
/// providers.add(
///     AlertsServiceProvider::new()
///         .check(DatabaseCheck::default())
///         .check(InlineCheck::new("disk", |_| async { true }).fail_after(2))
///         .owner::<Server>()
///         .routes(),
/// );
/// ```
#[derive(Clone, Default)]
pub struct AlertsServiceProvider {
    checks: Vec<Arc<dyn Check>>,
    owners: Vec<OwnerRegistration>,
    routes: bool,
}

impl fmt::Debug for AlertsServiceProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AlertsServiceProvider")
            .field(
                "checks",
                &self.checks.iter().map(|check| check.key()).collect::<Vec<_>>(),
            )
            .field("owners", &self.owners.len())
            .field("routes", &self.routes)
            .finish()
    }
}

impl AlertsServiceProvider {
    /// The provider, with no checks or owners yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `check` (the PHP `alerts.checks` list). An invalid default escalation policy
    /// fails the boot.
    #[must_use]
    pub fn check(mut self, check: impl Check) -> Self {
        self.checks.push(Arc::new(check));
        self
    }

    /// Registers the host model `M` as an owner of health checks: its rows run, alert and notify
    /// through [`AlertOwner`].
    #[must_use]
    pub fn owner<M: AlertOwner>(mut self) -> Self {
        self.owners.push(Arc::new(|owners: &Owners| owners.register::<M>()));
        self
    }

    /// Serves the health endpoint at `ALERTS_ROUTE_URI` (PHP's `Health::routes()`): unauthenticated
    /// unless the host wraps it in middleware.
    #[must_use]
    pub fn routes(mut self) -> Self {
        self.routes = true;
        self
    }
}

/// The scheduler call of an `ALERTS_SCHEDULE_FREQUENCY` value (validated at boot; an unknown one
/// falls back to every minute here so `register` never panics).
fn schedule_frequency(task: &mut laravel::schedule::Task, frequency: &str) {
    match frequency {
        "everyTwoMinutes" => task.every_two_minutes(),
        "everyThreeMinutes" => task.every_three_minutes(),
        "everyFourMinutes" => task.every_four_minutes(),
        "everyFiveMinutes" => task.every_five_minutes(),
        "everyTenMinutes" => task.every_ten_minutes(),
        "everyFifteenMinutes" => task.every_fifteen_minutes(),
        "everyThirtyMinutes" => task.every_thirty_minutes(),
        "hourly" => task.hourly(),
        "everyOddHour" => task.cron("0 1-23/2 * * *"),
        "everyTwoHours" => task.every_two_hours(),
        "everyThreeHours" => task.every_three_hours(),
        "everyFourHours" => task.every_four_hours(),
        "everySixHours" => task.every_six_hours(),
        "daily" => task.daily(),
        "twiceDaily" => task.twice_daily(1, 13),
        "weekly" => task.weekly(),
        "monthly" => task.monthly(),
        "quarterly" => task.quarterly(),
        "yearly" => task.yearly(),
        _ => task.every_minute(),
    };
}

impl ServiceProvider for AlertsServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        package_toolkit_for_rust_laravel::configure(config, env);
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.discover(env!("CARGO_CRATE_NAME"));
        translation::register(NAMESPACE, &LANG);
        let checks = Arc::new(Checks::default());
        app.instance_as(Arc::clone(&checks));
        app.instance_as(Arc::new(HealthManager::new(checks)) as Arc<dyn HealthApi>);
        let owners = Owners::default();
        for registration in &self.owners {
            registration(&owners);
        }
        app.instance(owners);
        let config = app.config().section::<AlertsConfig>().clone();
        if config.run_migrations {
            app.migrations().add(migrations());
        }
        if config.schedule_enabled {
            // On one runner, with a five-minute overlap lock: the command only queues jobs, so a
            // scheduler killed mid-run can't hold all monitoring for the default 24 hours.
            let task = app.schedule().command("alerts:perform-health-checks");
            task.without_overlapping_for(5.minutes()).on_one_runner();
            schedule_frequency(task, &config.schedule_frequency);
        }
        // Pruning follows `ALERTS_HISTORY` alone: turning the schedule off must not stop it.
        if config.history_enabled {
            app.schedule().command("alerts:prune-runs").daily();
        }
        if config.silence {
            app.schedule().command("alerts:prune-silences").daily();
        }
        if self.routes {
            let uri = config.route_uri();
            app.routing().web(move |route| {
                route.get(&uri, crate::http::health_endpoint);
            });
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.config()
            .section::<AlertsConfig>()
            .validate()
            .map_err(AlertsError::InvalidConfiguration)?;
        let checks = app.resolve::<Checks>().await?;
        for check in &self.checks {
            checks.register(Arc::clone(check))?;
        }
        Ok(())
    }
}
