//! One mutex row per (model, lifecycle, quota, scope values): entering a quota'd state locks it,
//! so concurrent entries into one partition are serialised.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("lifecycle_quota_locks", |table| {
            table.id();
            table.string("subject_type").length(191);
            table.string("lifecycle").length(64);
            table.string("quota").length(64);
            table.string("scope_key").length(191);
            table.timestamp("created_at").nullable();
            table
                .unique(["subject_type", "lifecycle", "quota", "scope_key"])
                .name("lifecycle_quota_locks_unique");
        })
        .await
}
