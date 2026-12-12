//! Rolling transitions back.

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
use laravel::model::create;
use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::events::LifecycleRolledBack;
use lifecycle_for_rust_laravel::{LifecycleError, LifecycleSubject, TransitionKind, lifecycle_of};
use serde_json::json;

fn codes(error: &LifecycleError) -> Vec<String> {
    error
        .decision()
        .map_or_default(lifecycle_for_rust_laravel::Decision::codes)
}

#[laravel::test(app = common::create)]
async fn the_last_transition_rolls_back(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<LifecycleRolledBack>();
    let ticket = create!(Ticket {
        priority: None,
        stage: None
    })
    .await?;
    let priority = ticket.lifecycle(Some("priority"));
    priority.apply("raise").await?;
    assert!(priority.can_rollback().await?.allowed);
    let result = priority.clone().because("Oops").rollback(false).await?;
    assert_eq!((result.from.as_str(), result.to.as_str()), ("2", "1"));
    assert_eq!(result.reverted.len(), 1);
    assert_eq!(result.records[0].kind, TransitionKind::Rollback);
    events.assert_dispatched::<LifecycleRolledBack>();
    app.assert_database_has("tickets", json!({ "id": ticket.id, "priority": 1 }))
        .await;
    assert_eq!(codes(&priority.rollback(false).await.unwrap_err()), ["not_reversible"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn rolling_back_to_an_earlier_row_reverts_the_path(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let handle = lifecycle_of(&listing).by(&user);
    let initial = handle.history(1).await?[0].id;
    let published = handle.apply("publish").await?;
    handle.apply("close").await?;
    let result = handle.rollback_to(published.record.id, false).await?;
    assert_eq!(result.reverted.len(), 1);
    assert_eq!(handle.state().await?, "active");
    handle.apply("close").await?;
    let result = handle.rollback_to(initial, false).await?;
    assert_eq!(result.reverted.len(), 2);
    assert_eq!(handle.state().await?, "draft");
    assert_eq!(
        codes(&handle.rollback_to(initial, false).await.unwrap_err()),
        ["nothing_to_rollback"]
    );
    assert_eq!(
        codes(&handle.rollback_to(999_999, false).await.unwrap_err()),
        ["not_on_path"]
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_irreversible_transition_stays(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("archive").await?;
    let decision = lifecycle_of(&listing).by(&user).can_rollback().await?;
    assert!(decision.has("irreversible"), "{:?}", decision.codes());
    Ok(())
}

fn windowed() -> Application {
    common::configure()
        .with_env("LIFECYCLE_ROLLBACK_DEFAULT_WINDOW", "1 hour")
        .create()
}

#[laravel::test(app = windowed)]
async fn a_rollback_window_closes(app: Application) -> laravel::Result<()> {
    let ticket = create!(Ticket {
        priority: None,
        stage: None
    })
    .await?;
    let stage = ticket.lifecycle(Some("stage"));
    stage.apply("open").await?;
    assert!(stage.can_rollback().await?.allowed);
    app.travel(2.hours());
    assert!(stage.can_rollback().await?.has("rollback_window_passed"));
    assert_eq!(
        codes(&stage.rollback(false).await.unwrap_err()),
        ["rollback_window_passed"]
    );
    Ok(())
}
