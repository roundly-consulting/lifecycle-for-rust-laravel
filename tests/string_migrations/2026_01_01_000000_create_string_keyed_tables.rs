use laravel::db::AnyTransaction;
use laravel::db::schema::Blueprint;

/// A key column typed for `kind` (the PHP twin's `bigint` / `uuid` / `ulid`).
fn key(table: &mut Blueprint, kind: &str) {
    match kind {
        "uuid" => {
            table.uuid("id");
            table.primary("id");
        }
        "ulid" => {
            table.ulid("id");
            table.primary("id");
        }
        _ => {
            table.id();
        }
    }
}

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    let subjects = lifecycle_for_rust_laravel::subject_key_type();
    let actors = lifecycle_for_rust_laravel::actor_key_type();
    tx.schema()
        .create("gadgets", |table| {
            key(table, subjects);
            table.string("title").default("gadget");
            table.string("status").nullable();
            table.timestamps();
        })
        .await?;
    tx.schema()
        .create("people", |table| {
            key(table, actors);
            table.string("name").default("person");
        })
        .await
}
