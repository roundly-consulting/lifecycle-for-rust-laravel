use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name").default("user");
            table.boolean("admin").default(false);
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("listings", |table| {
            table.id();
            table.big_integer("user_id").nullable();
            table.string("title").default("listing");
            table.string("status").length(64).nullable();
            table.date_time("published_at").nullable();
            table.date_time("expires_at").nullable();
            table.timestamps();
            table.soft_deletes();
            table.index(["status", "user_id"]);
        })
        .await?;
    tx.schema()
        .create("tickets", |table| {
            table.id();
            table.integer("priority").nullable();
            table.string("stage").length(64).nullable();
            table.timestamps();
        })
        .await
}
