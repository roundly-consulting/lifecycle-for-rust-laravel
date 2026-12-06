use laravel::db::AnyTransaction;

/// Logged-in users for the `ActorFromAuth` middleware.
pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("accounts", |table| {
            table.id();
            table.string("name").default("");
            table.string("password").default("");
            table.string("remember_token").nullable();
            table.timestamps();
        })
        .await
}
