//! The identity of a schedule of a check with a `unique_by`: the unique index makes scheduling
//! the same thing twice update the one live row.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("health_checks", |table| {
            table.char("identity_hash").length(64).nullable();
            table.unique(["identity_hash"]).name("health_checks_identity_hash_unique");
        })
        .await
}
