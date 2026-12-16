use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("teams", |table| {
            table.id();
            table.string("name").default("team");
            table.timestamps();
            table.timestamp("deleted_at").nullable();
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
