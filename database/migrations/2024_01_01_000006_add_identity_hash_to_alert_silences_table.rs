//! The identity of an immediate silence: the unique index makes muting the same thing twice
//! update the one row. The PHP twin also collapses duplicates written before the column existed;
//! a Rust install never held such rows, so only the schema is ported.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("alert_silences", |table| {
            table.char("identity_hash").length(64).nullable();
            table.unique(["identity_hash"]).name("alert_silences_identity_hash_unique");
        })
        .await
}
