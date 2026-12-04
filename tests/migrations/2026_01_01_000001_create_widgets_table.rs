use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("widgets", |table| {
            table.id();
            table.big_integer("owner_id").nullable();
            table.string("state").length(64).nullable();
            table.decimal("amount", 10, 2).nullable();
            table.date("due_on").nullable();
            table.uuid("token").nullable();
            table.time("opens").nullable();
            table.string("deadline").nullable();
            table.binary("blob").nullable();
            table.date_time("published_at").nullable();
            table.timestamps();
        })
        .await
}
