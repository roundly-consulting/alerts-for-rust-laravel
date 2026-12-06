//! The `alert_silences` table: mutes by check key, tag or `*`, global or for one owner.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("alert_silences", |table| {
            table.id();
            table.string("key").index();
            // `ALERTS_KEY_TYPE`: the crate's `uuid-keys` / `ulid-keys` feature picks the column.
            #[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
            table.nullable_morphs("notifiable");
            #[cfg(feature = "uuid-keys")]
            table.nullable_uuid_morphs("notifiable");
            #[cfg(feature = "ulid-keys")]
            table.nullable_ulid_morphs("notifiable");
            table.string("reason").nullable();
            table.timestamp("starts_at").nullable();
            table.timestamp("ends_at").nullable();
            table.timestamps();
        })
        .await
}
