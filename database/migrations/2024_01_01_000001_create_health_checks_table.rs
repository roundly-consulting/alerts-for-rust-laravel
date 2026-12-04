//! The `health_checks` table, column for column the PHP twin's migration: one row per owner and
//! scheduled (or on-demand, `frequency` null) check, with its flap counters.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("health_checks", |table| {
            table.id();
            table.morphs("notifiable");
            table.string("health_check");
            table.string("frequency").nullable();
            // Quoted, as the PHP twin writes them: the schema golden compares the DDL default.
            table.small_integer("max_attempts").unsigned().default("1");
            table.small_integer("decay_minutes").unsigned().default("1");
            table.integer("consecutive_failures").unsigned().default("0");
            table.integer("consecutive_successes").unsigned().default("0");
            table.jsonb("tags").nullable();
            table.jsonb("meta").nullable();
            table.timestamps();
            table.soft_deletes();
        })
        .await
}
