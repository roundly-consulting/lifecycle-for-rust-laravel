//! One row per (subject, lifecycle): a mirror of the host attribute used to detect drift, plus
//! what the engine needs under the lock (entry time, version, occurrence counters, freeze).

use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("lifecycle_states", |table| {
            table.id();
            crate::keys::subject_morphs(table);
            table.string("lifecycle").length(64);
            table.string("state").length(64);
            table.string("previous_state").length(64).nullable();
            table.date_time("entered_at");
            // Quoted, as the PHP twin writes it: the schema golden compares the DDL default.
            table.integer("version").unsigned().default("0");
            table.jsonb("counters").nullable();
            table.date_time("frozen_at").nullable();
            table.date_time("frozen_until").nullable();
            table.text("frozen_reason").nullable();
            crate::keys::actor_morphs(table, "frozen_by");
            table.timestamps();
            table.unique(["subject_type", "subject_id", "lifecycle"]).name("lifecycle_states_subject_unique");
            table.index(["lifecycle", "state", "entered_at"]).name("lifecycle_states_dwell_idx");
            table.index(["lifecycle", "frozen_at"]).name("lifecycle_states_frozen_idx");
        })
        .await
}
