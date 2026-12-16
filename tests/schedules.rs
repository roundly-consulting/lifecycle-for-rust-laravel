//! Expiries, warnings, scheduled transitions, the sweep, trashing and purging.

// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use common::{Listing, Ticket, User};
use laravel::event;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::data::{Payload, PruneOptions, SweepOptions};
use lifecycle_for_rust_laravel::enums::{ScheduleKind, ScheduleOutcome, ScheduleStatus};
use lifecycle_for_rust_laravel::events::{LifecycleExpired, LifecycleExpiring, ScheduledTransitionFailed};
use lifecycle_for_rust_laravel::{
    Interval, LifecycleError, LifecycleSubject, TransitionKind, allow_direct_writes, due_schedules, failed_schedules,
    lifecycle, lifecycle_of,
};
use serde_json::json;

async fn published() -> laravel::Result<(User, Listing)> {
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    Ok((user, listing))
}

fn days(days: i64) -> Interval {
    Interval::days(days)
}

#[laravel::test(app = common::create)]
async fn entering_an_expiring_state_schedules_its_expiry(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let (_, listing) = published().await?;
    let handle = lifecycle_of(&listing);
    let now = common::contract_now();
    assert_eq!(handle.expires_at().await?, Some(days(30).add_to(now)));
    let scheduled = handle.scheduled().await?;
    assert_eq!(scheduled.len(), 1);
    assert_eq!(scheduled[0].kind, ScheduleKind::Expiry);
    assert_eq!(scheduled[0].due_at, days(33).add_to(now));
    assert_eq!(scheduled[0].next_warn_at, Some(days(23).add_to(now)));
    assert!(handle.is_expiring_within(days(31)).await?);
    assert!(!handle.is_expired().await?);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn warnings_fire_once_per_lead_and_the_expiry_runs_after_grace(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let events = event::fake().only::<LifecycleExpiring>().only::<LifecycleExpired>();
    let (_, listing) = published().await?;
    app.travel(24 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.warned, 1);
    assert_eq!(result.executed, 0);
    assert_eq!(
        lifecycle().await?.send_expiry_warnings(SweepOptions::default()).await?,
        0
    );
    app.travel(5 * 24.hours());
    assert_eq!(
        lifecycle().await?.send_expiry_warnings(SweepOptions::default()).await?,
        1
    );
    events.assert_dispatched_times::<LifecycleExpiring>(2);
    app.travel(24.hours());
    let handle = lifecycle_of(&listing);
    assert!(handle.is_expired().await?);
    assert!(handle.is_in_grace().await?);
    assert_eq!(handle.effective_state().await?, "expired");
    assert_eq!(lifecycle().await?.sweep(None, None).await?.executed, 0);
    app.travel(3 * 24.hours());
    assert_eq!(
        due_schedules(lifecycle_for_rust_laravel::time::now(), 10).await?.len(),
        1
    );
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.executed, 1, "{result:?}");
    assert_eq!(result.total(), 1);
    events.assert_dispatched::<LifecycleExpired>();
    assert_eq!(handle.state().await?, "expired");
    assert_eq!(
        handle.last_transition().await?.map(|record| record.kind),
        Some(TransitionKind::Expiry)
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_expiry_can_be_set_extended_renewed_and_cleared(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let (user, listing) = published().await?;
    let now = common::contract_now();
    let handle = lifecycle_of(&listing).by(&user);
    assert_eq!(handle.expire_at(days(5).add_to(now)).await?, days(5).add_to(now));
    assert_eq!(handle.extend(days(2)).await?, days(7).add_to(now));
    assert_eq!(handle.renew(None).await?, days(30).add_to(now));
    assert_eq!(handle.renew(Some(days(1))).await?, days(1).add_to(now));
    assert!(handle.never_expire().await?);
    assert_eq!(handle.expires_at().await?, None);
    assert!(!handle.never_expire().await?);
    let error = handle.extend(days(1)).await.unwrap_err();
    assert!(matches!(error, LifecycleError::Expiry(_)));
    let draft = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let error = lifecycle_of(&draft).renew(None).await.unwrap_err();
    assert!(matches!(error, LifecycleError::Expiry(_)));
    Ok(())
}

async fn open_ticket() -> laravel::Result<Ticket> {
    let ticket = create!(Ticket {
        priority: None,
        stage: None
    })
    .await?;
    ticket.lifecycle(Some("stage")).apply("open").await?;
    Ok(ticket)
}

#[laravel::test(app = common::create)]
async fn scheduled_transitions_run_when_due(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let ticket = open_ticket().await?;
    let user = create!(User { name: "Ada" }).await?;
    let handle = ticket.lifecycle(Some("stage")).by(&user);
    let mut note = Payload::new();
    note.insert("note".to_owned(), json!("Later"));
    let at = days(2).add_to(common::contract_now());
    let scheduled = handle.clone().with(note).schedule("close", at).await?;
    assert_eq!(scheduled.status, ScheduleStatus::Pending);
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "id": scheduled.id, "scheduled_by_type": "User", "scheduled_by_id": user.id }),
    )
    .await;
    assert_eq!(handle.scheduled().await?.len(), 1);
    let error = handle.schedule("open", at).await.unwrap_err();
    assert!(
        error
            .decision()
            .is_some_and(|decision| decision.has("not_from_current_state"))
    );
    let error = lifecycle_of(&published().await?.1)
        .schedule("close", at)
        .await
        .unwrap_err();
    assert!(
        error
            .decision()
            .is_some_and(|decision| decision.has("system_not_allowed"))
    );
    app.travel(3 * 24.hours());
    let options = SweepOptions {
        skip_warnings: true,
        ..SweepOptions::default()
    };
    let result = lifecycle().await?.run_due_schedules(options).await?;
    assert_eq!(result.executed, 1);
    assert_eq!(handle.state().await?, "closed");
    let last = handle.last_transition().await?.unwrap_or_else(|| panic!());
    assert_eq!(last.kind, TransitionKind::Scheduled);
    assert!(last.system);
    assert_eq!(handle.scheduled().await?.len(), 0);
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "transition": "close", "outcome": "executed" }),
    )
    .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_scheduled_transition_can_be_cancelled(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let ticket = open_ticket().await?;
    let handle = ticket.lifecycle(Some("stage"));
    handle.schedule("close", days(1).add_to(common::contract_now())).await?;
    assert!(handle.cancel_scheduled("close").await?);
    assert!(!handle.cancel_scheduled("close").await?);
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "transition": "close", "status": "cancelled" }),
    )
    .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_frozen_subject_defers_and_a_left_state_cancels(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let events = event::fake().only::<ScheduledTransitionFailed>();
    let ticket = open_ticket().await?;
    let handle = ticket.lifecycle(Some("stage"));
    handle.schedule("close", days(1).add_to(common::contract_now())).await?;
    handle.freeze(None).await?;
    app.travel(2 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.deferred, 1, "{result:?}");
    handle.unfreeze().await?;
    handle.rollback(false).await?;
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "transition": "close", "outcome": "state_left" }),
    )
    .await;
    events.assert_not_dispatched::<ScheduledTransitionFailed>();
    assert_eq!(failed_schedules(10).await?.len(), 0);
    assert!(!handle.retry_scheduled("close").await?);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn trashing_pauses_and_restoring_resumes(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let (_, mut listing) = published().await?;
    let now = lifecycle_for_rust_laravel::time::now();
    update!(listing { deleted_at: Some(now) }).await?;
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "subject_id": listing.id, "status": "paused" }),
    )
    .await;
    let error = lifecycle_of(&listing).as_system().apply("expire").await.unwrap_err();
    assert!(matches!(error, LifecycleError::SubjectTrashed(_)));
    assert!(lifecycle_of(&listing).check("close").await?.has("subject_trashed"));
    update!(listing { deleted_at: None }).await?;
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "subject_id": listing.id, "status": "pending" }),
    )
    .await;
    let id = listing.id;
    listing.delete().await?;
    app.assert_database_count("lifecycle_transitions", 0).await;
    app.assert_database_missing("lifecycle_states", json!({ "subject_id": id }))
        .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_moved_expiry_attribute_is_followed(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (_, listing) = published().await?;
    let mut listing = Listing::query()
        .filter(Listing::id.eq(listing.id))
        .first()
        .await?
        .unwrap_or_else(|| panic!());
    allow_direct_writes(async {
        update!(listing {
            title: "Renamed".to_owned()
        })
        .await
    })
    .await?;
    assert_eq!(lifecycle_of(&listing).state().await?, "active");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn pruning_deletes_old_rows(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let (user, listing) = published().await?;
    lifecycle_of(&listing).by(&user).apply("close").await?;
    app.travel(40 * 24.hours());
    let options = PruneOptions {
        history_older_than_days: Some(30),
        schedules_older_than_days: Some(30),
        dry_run: true,
    };
    let counted = lifecycle().await?.prune(options.clone()).await?;
    assert_eq!(counted.history_deleted, 3);
    assert_eq!(counted.schedules_deleted, 1);
    let deleted = lifecycle()
        .await?
        .prune(PruneOptions {
            dry_run: false,
            ..options
        })
        .await?;
    assert_eq!(deleted, counted);
    app.assert_database_count("lifecycle_transitions", 0).await;
    let error = lifecycle()
        .await?
        .prune(PruneOptions {
            history_older_than_days: Some(0),
            ..PruneOptions::default()
        })
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::InvalidUsage(_)));
    Ok(())
}

/// SQLite counts the rows a foreign key nulls as changed too (laravel-rust 0.3): a pruned
/// schedule still named by a kept history row is one deleted schedule, as PHP reports.
#[laravel::test(app = common::create)]
async fn pruning_counts_only_the_deleted_rows(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let ticket = open_ticket().await?;
    let handle = ticket.lifecycle(Some("stage"));
    handle.schedule("close", days(2).add_to(common::contract_now())).await?;
    app.travel(3 * 24.hours());
    let options = SweepOptions {
        skip_warnings: true,
        ..SweepOptions::default()
    };
    assert_eq!(lifecycle().await?.run_due_schedules(options).await?.executed, 1);
    app.travel(40 * 24.hours());
    let options = PruneOptions {
        history_older_than_days: None,
        schedules_older_than_days: Some(30),
        dry_run: false,
    };
    let deleted = lifecycle().await?.prune(options).await?;
    assert_eq!((deleted.history_deleted, deleted.schedules_deleted), (0, 1));
    app.assert_database_count("lifecycle_schedules", 0).await;
    app.assert_database_has(
        "lifecycle_transitions",
        json!({ "transition": "close", "schedule_id": null }),
    )
    .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn finished_schedule_outcomes_are_recorded(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let (user, listing) = published().await?;
    lifecycle_of(&listing).by(&user).apply("close").await?;
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "kind": "expiry", "status": "cancelled", "outcome": ScheduleOutcome::StateLeft.as_str() }),
    )
    .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_sweep_pauses_trashed_subjects_and_resumes_restored_ones(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let (_, listing) = published().await?;
    let trash = |at: Option<laravel::time::Timestamp>| {
        laravel::db::table("listings")
            .filter(laravel::db::col("id").eq(listing.id))
            .update(laravel::db::Values::new().set("deleted_at", at))
    };
    trash(Some(common::contract_now())).await?;
    app.travel(40 * 24.hours());
    assert_eq!(lifecycle().await?.sweep(None, None).await?.skipped, 1);
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "subject_id": listing.id, "status": "paused" }),
    )
    .await;
    trash(None).await?;
    lifecycle().await?.sweep(None, None).await?;
    lifecycle().await?.sweep(None, None).await?;
    assert_eq!(lifecycle_of(&listing).state().await?, "expired");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_schedule_of_an_unregistered_subject_type_ends_as_subject_missing(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    laravel::db::table("lifecycle_schedules")
        .update(laravel::db::Values::new().set("subject_type", "ghost"))
        .await?;
    app.travel(40 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!((result.cancelled, result.errored), (1, 0), "{result:?}");
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "subject_type": "ghost", "status": "cancelled", "outcome": "subject_missing" }),
    )
    .await;
    Ok(())
}
