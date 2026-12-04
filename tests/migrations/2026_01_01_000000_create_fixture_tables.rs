use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("teams", |table| {
            table.id();
            table.string("name").default("team");
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("users", |table| {
            table.id();
            table.big_integer("team_id").nullable();
            table.string("email").nullable();
            table.string("role").default("member");
            table.timestamps();
        })
        .await?;
    Ok(())
}
