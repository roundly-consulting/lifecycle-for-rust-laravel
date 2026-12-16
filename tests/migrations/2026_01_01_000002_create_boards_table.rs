use laravel::db::Transaction;

/// A team-scoped subject for the teams bridge (feature `teams`).
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("boards", |table| {
            table.id();
            table.big_integer("team_id").nullable().index();
            table.string("status").length(64).nullable();
            table.timestamps();
        })
        .await
}
