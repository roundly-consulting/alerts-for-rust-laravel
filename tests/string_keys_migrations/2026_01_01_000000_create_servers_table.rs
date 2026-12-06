use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("servers", |table| {
            #[cfg(feature = "uuid-keys")]
            table.uuid("id").primary();
            #[cfg(not(feature = "uuid-keys"))]
            table.ulid("id").primary();
            table.string("name").default("server");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("email").nullable();
            table.timestamps();
        })
        .await
}
