use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("gadgets", |table| {
            table.id();
            table.big_integer("owner_id").nullable();
            table.string("state").length(64).nullable();
            table.integer("price").default("0");
            table.date_time("opens_at").nullable();
            table.date_time("closes_at").nullable();
            table.date_time("started_at").nullable();
            table.date_time("expires_on").nullable();
            table.timestamps();
        })
        .await
}
