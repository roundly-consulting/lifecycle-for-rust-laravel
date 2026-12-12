//! The append-only history: one row per state change, rollback step, adoption and
//! initialization.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("lifecycle_transitions", |table| {
            table.id();
            crate::keys::subject_morphs(table);
            table.string("lifecycle").length(64);
            table.string("kind").length(16);
            table.string("transition").length(64).nullable();
            table.string("from_state").length(64).nullable();
            table.string("to_state").length(64);
            crate::keys::actor_morphs(table, "actor");
            // Quoted, as the PHP twin writes it: the schema golden compares the DDL default.
            table.boolean("is_system").default("0");
            table.text("reason").nullable();
            table.jsonb("context").nullable();
            table.jsonb("snapshot").nullable();
            table.date_time("previous_entered_at").nullable();
            table.jsonb("counter_before").nullable();
            table.integer("version").unsigned();
            table.foreign_id("reverts_id").nullable().references("lifecycle_transitions").null_on_delete();
            table.foreign_id("schedule_id").nullable().references("lifecycle_schedules").null_on_delete();
            table.string("idempotency_key").length(191).nullable();
            table.date_time("occurred_at");
            // Nullable unique columns accept many NULLs on every supported engine.
            table.unique(["reverts_id"]).name("lifecycle_transitions_reverts_unique");
            table.unique(["schedule_id"]).name("lifecycle_transitions_schedule_unique");
            table
                .unique(["subject_type", "subject_id", "lifecycle", "idempotency_key"])
                .name("lifecycle_transitions_idem_unique");
            table
                .index(["subject_type", "subject_id", "lifecycle", "id"])
                .name("lifecycle_transitions_stack_idx");
            table.index(["occurred_at"]).name("lifecycle_transitions_occurred_idx");
        })
        .await
}
