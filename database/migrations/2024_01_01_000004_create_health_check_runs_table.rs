//! The `health_check_runs` table: the run history behind uptime and p95 latency.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("health_check_runs", |table| {
            table.id();
            table.foreign_id("health_check_id").references("health_checks").cascade_on_delete();
            table.string("status");
            table.integer("duration_ms").unsigned().default("0");
            table.text("message").nullable();
            table.jsonb("meta").nullable();
            table.timestamp("ran_at").index();
            table.index(["health_check_id", "ran_at"]);
        })
        .await
}
