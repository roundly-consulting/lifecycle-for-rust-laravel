//! Future system transitions: TTL expiries and scheduled transitions. An open row holds its slot
//! (`@expiry` or the transition name); a finished one releases it (NULL), so the nullable unique
//! index works as a portable partial unique index.

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("lifecycle_schedules", |table| {
            table.id();
            crate::keys::subject_morphs(table);
            table.string("lifecycle").length(64);
            table.string("kind").length(16);
            table.string("transition").length(64);
            table.string("for_state").length(64);
            table.string("status").length(16).default("pending");
            table.string("pending_slot").length(72).nullable();
            table.date_time("due_at");
            table.date_time("expires_at").nullable();
            table.date_time("next_warn_at").nullable();
            // Quoted, as the PHP twin writes it: the schema golden compares the DDL default.
            table.tiny_integer("warnings_sent").unsigned().default("0");
            table.small_integer("attempts").unsigned().default("0");
            table.string("last_denial").length(64).nullable();
            table.string("outcome").length(32).nullable();
            table.boolean("is_override").default("0");
            crate::keys::actor_morphs(table, "scheduled_by");
            table.jsonb("context").nullable();
            // Plain indexed columns, not foreign keys: an FK here would form a cycle with
            // lifecycle_transitions.schedule_id.
            table.big_integer("created_by_transition_id").unsigned().nullable();
            table.big_integer("cancelled_by_transition_id").unsigned().nullable();
            table.date_time("finished_at").nullable();
            table.timestamps();
            table.index(["created_by_transition_id"]).name("lifecycle_schedules_created_by_idx");
            table.index(["cancelled_by_transition_id"]).name("lifecycle_schedules_cancelled_by_idx");
            table
                .unique(["subject_type", "subject_id", "lifecycle", "pending_slot"])
                .name("lifecycle_schedules_slot_unique");
            table.index(["status", "due_at"]).name("lifecycle_schedules_due_idx");
            table.index(["status", "next_warn_at"]).name("lifecycle_schedules_warn_idx");
            table
                .index(["subject_type", "subject_id", "lifecycle", "status"])
                .name("lifecycle_schedules_subject_idx");
            table.index(["finished_at"]).name("lifecycle_schedules_finished_idx");
        })
        .await
}
