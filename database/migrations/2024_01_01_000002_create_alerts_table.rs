//! The `alerts` table: an incident per health check, with at most one open at a time.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("alerts", |table| {
            table.id();
            // `ALERTS_KEY_TYPE`: the crate's `uuid-keys` / `ulid-keys` feature picks the column.
            #[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
            table.morphs("notifiable");
            #[cfg(feature = "uuid-keys")]
            table.uuid_morphs("notifiable");
            #[cfg(feature = "ulid-keys")]
            table.ulid_morphs("notifiable");
            table.foreign_id("health_check_id").references("health_checks").cascade_on_delete();
            table.string("status").default("failed");
            table.small_integer("escalation_level").unsigned().default("0");
            table.text("message").nullable();
            table.jsonb("meta").nullable();
            table.timestamp("triggered_at");
            table.timestamp("recovered_at").nullable();
            // 1 while this is the check's open alert, NULL once it recovers: NULLs never collide in
            // a unique index, so the index below admits any number of closed alerts but only one
            // open alert per check.
            table.tiny_integer("open_slot").unsigned().nullable();
            table.timestamps();
            table.soft_deletes();
            table
                .index(["notifiable_type", "notifiable_id", "health_check_id"])
                .name("alerts_notifiable_health_check_index");
            table.unique(["health_check_id", "open_slot"]).name("alerts_one_open_per_health_check");
        })
        .await
}
