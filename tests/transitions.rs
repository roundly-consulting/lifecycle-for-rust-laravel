//! Applying, checking and refusing transitions.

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
use lifecycle_for_rust_laravel::data::Payload;
use lifecycle_for_rust_laravel::events::{
    LifecycleAdopted, LifecycleTransitionDenied, LifecycleTransitioned, LifecycleTransitioning,
};
use lifecycle_for_rust_laravel::{
    LifecycleError, LifecycleSubject, TransitionKind, TransitionRequest, allow_direct_writes, lifecycle, lifecycle_of,
};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::json;

async fn setup() -> laravel::Result<(User, Listing)> {
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    Ok((user, listing))
}

fn denied_codes(error: &LifecycleError) -> Vec<String> {
    error
        .decision()
        .map_or_default(lifecycle_for_rust_laravel::Decision::codes)
}

#[laravel::test(app = common::create)]
async fn a_new_subject_starts_in_the_initial_state(app: Application) -> laravel::Result<()> {
    let (_, listing) = setup().await?;
    let handle = lifecycle_of(&listing);
    assert_eq!(handle.state().await?, "draft");
    assert_eq!(handle.version().await?, 1);
    let history = handle.history(10).await?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].kind, TransitionKind::Initial);
    app.assert_database_has("listings", json!({ "id": listing.id, "status": "draft" }))
        .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_owner_publishes_and_the_events_follow(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let events = event::fake()
        .only::<LifecycleTransitioned>()
        .only::<LifecycleTransitioning>();
    let (user, listing) = setup().await?;
    let result = lifecycle_of(&listing).by(&user).apply("publish").await?;
    assert_eq!(result.from.as_deref(), Some("draft"));
    assert_eq!(result.to, "active");
    assert!(!result.replayed);
    assert_eq!(result.record.actor, Some(ModelRef::of(&user)));
    events.assert_dispatched_times::<LifecycleTransitioning>(1);
    events.assert_dispatched_where::<LifecycleTransitioned>(|event| event.to == "active" && event.version == 2);
    let handle = lifecycle_of(&listing);
    assert!(handle.is(["active"]).await?);
    assert!(!handle.is_terminal().await?);
    assert_eq!(handle.entered_at().await?, Some(common::contract_now()));
    app.assert_database_has("listings", json!({ "id": listing.id, "status": "active" }))
        .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_stranger_is_refused_with_a_denial(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let events = event::fake().only::<LifecycleTransitionDenied>();
    let (_, listing) = setup().await?;
    let stranger = create!(User { name: "Eve" }).await?;
    let error = lifecycle_of(&listing).by(&stranger).apply("publish").await.unwrap_err();
    assert_eq!(denied_codes(&error), ["unauthorized"]);
    events.assert_dispatched::<LifecycleTransitionDenied>();
    assert!(!lifecycle_of(&listing).by(&stranger).can("publish").await?);
    let attempt = lifecycle_of(&listing).by(&stranger).attempt("publish").await?;
    assert!(!attempt.succeeded);
    assert!(attempt.decision.has("unauthorized"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn structural_denials_name_the_problem(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    let handle = lifecycle_of(&listing).by(&user);
    assert_eq!(
        denied_codes(&handle.apply("nope").await.unwrap_err()),
        ["unknown_transition"]
    );
    assert_eq!(
        denied_codes(&handle.apply("close").await.unwrap_err()),
        ["not_from_current_state"]
    );
    assert_eq!(
        denied_codes(&handle.apply("expire").await.unwrap_err()),
        ["not_from_current_state"]
    );
    handle.apply("archive").await?;
    assert_eq!(
        denied_codes(&handle.apply("publish").await.unwrap_err()),
        ["terminal_state"]
    );
    assert!(handle.is_terminal().await?);
    assert!(handle.check_transition_to("active").await?.has("terminal_state"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn transition_to_finds_the_one_transition(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    let result = lifecycle_of(&listing).by(&user).transition_to("active").await?;
    assert_eq!(result.transition.as_deref(), Some("publish"));
    assert!(lifecycle_of(&listing).by(&user).can_transition_to("closed").await?);
    let error = lifecycle_of(&listing).transition_to("nowhere").await.unwrap_err();
    assert!(matches!(error, LifecycleError::UnknownState { .. }));
    let denied = lifecycle_of(&listing).by(&user).check_transition_to("draft").await?;
    assert!(denied.has("no_transition_to_state"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn system_rules_apply(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    lifecycle_of(&listing).as_system().apply("publish").await?;
    assert!(
        lifecycle_of(&listing)
            .by(&user)
            .check("expire")
            .await?
            .has("system_only")
    );
    lifecycle_of(&listing).by(&user).apply("close").await?;
    let error = lifecycle_of(&listing)
        .as_system()
        .because("x")
        .apply("reopen")
        .await
        .unwrap_err();
    assert_eq!(denied_codes(&error), ["system_not_allowed"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn reasons_payloads_and_limits_are_checked(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    let handle = lifecycle_of(&listing).by(&user);
    handle.apply("publish").await?;
    let mut bad = Payload::new();
    bad.insert("note".to_owned(), json!(42));
    let error = handle.clone().with(bad).apply("close").await.unwrap_err();
    assert_eq!(denied_codes(&error), ["invalid_payload"]);
    let mut extra = Payload::new();
    extra.insert("other".to_owned(), json!(1));
    let error = handle.clone().with(extra).apply("archive").await.unwrap_err();
    assert!(matches!(error, LifecycleError::InvalidUsage(_)));
    handle.apply("close").await?;
    assert_eq!(
        denied_codes(&handle.apply("reopen").await.unwrap_err()),
        ["reason_required"]
    );
    handle.clone().because("Back").apply("reopen").await?;
    handle.apply("close").await?;
    let decision = handle.clone().because("Again").check("reopen").await?;
    assert!(decision.has("cooldown_active"));
    assert!(decision.retry_after.is_some());
    assert!(decision.is_retryable());
    let long = "x".repeat(1001);
    assert!(
        handle
            .clone()
            .because(long)
            .check("reopen")
            .await?
            .has("reason_too_long")
    );
    app.travel(2.hours());
    handle.clone().because("Twice").apply("reopen").await?;
    handle.apply("close").await?;
    app.travel(2.hours());
    handle.clone().because("Thrice").apply("reopen").await?;
    handle.apply("close").await?;
    app.travel(2.hours());
    let decision = handle.clone().because("Four").check("reopen").await?;
    assert!(decision.has("max_occurrences_reached"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn idempotency_keys_replay_the_first_result(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    let first = lifecycle_of(&listing)
        .by(&user)
        .idempotency_key("k1")
        .apply("publish")
        .await?;
    let again = lifecycle_of(&listing)
        .by(&user)
        .idempotency_key("k1")
        .apply("publish")
        .await?;
    assert!(again.replayed);
    assert_eq!(again.record.id, first.record.id);
    let error = lifecycle_of(&listing)
        .by(&user)
        .idempotency_key("k1")
        .apply("close")
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::IdempotencyConflict { .. }));
    let error = lifecycle_of(&listing)
        .idempotency_key("k".repeat(192))
        .apply("close")
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::InvalidUsage(_)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_stale_version_is_refused(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    let error = lifecycle_of(&listing)
        .by(&user)
        .expecting_version(7)
        .apply("publish")
        .await
        .unwrap_err();
    assert_eq!(denied_codes(&error), ["stale_version"]);
    lifecycle_of(&listing)
        .by(&user)
        .expecting_version(1)
        .apply("publish")
        .await?;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn direct_writes_are_refused_unless_allowed(app: Application) -> laravel::Result<()> {
    let events = event::fake().only::<LifecycleAdopted>();
    let (_, mut listing) = setup().await?;
    let error = update!(listing {
        status: Some("active".to_owned())
    })
    .await
    .unwrap_err();
    assert!(error.to_string().contains("status"), "{error}");
    let mut listing = Listing::query()
        .filter(Listing::id.eq(listing.id))
        .first()
        .await?
        .unwrap_or_else(|| panic!());
    allow_direct_writes(async {
        update!(listing {
            status: Some("active".to_owned())
        })
        .await
    })
    .await?;
    events.assert_dispatched::<LifecycleAdopted>();
    let history = lifecycle_of(&listing).history(5).await?;
    assert_eq!(history[0].kind, TransitionKind::Adopted);
    assert_eq!(history[0].to, "active");
    app.assert_database_count("lifecycle_schedules", 1).await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn unknown_subjects_and_lifecycles_fail(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (_, listing) = setup().await?;
    let error = lifecycle_of(&listing).on("nope").state().await.unwrap_err();
    assert!(matches!(error, LifecycleError::UnknownLifecycle(_)));
    let error = lifecycle()
        .await?
        .check(TransitionRequest::new(ModelRef::new("ghost", 1), "x"))
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::UnknownLifecycle(_)));
    let error = lifecycle()
        .await?
        .check(TransitionRequest::new(ModelRef::new("listing", 999_999), "x"))
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::SubjectNotPersisted(_)));
    let error = lifecycle()
        .await?
        .check(TransitionRequest::new(ModelRef::new("listing", "abc"), "x"))
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::InvalidUsage(_)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn integer_states_and_two_lifecycles(app: Application) -> laravel::Result<()> {
    let ticket = create!(Ticket {
        priority: None,
        stage: None
    })
    .await?;
    app.assert_database_has("tickets", json!({ "id": ticket.id, "priority": 1, "stage": "new" }))
        .await;
    let priority = ticket.lifecycle(Some("priority"));
    assert_eq!(priority.state().await?, "1");
    assert!(ticket.can_transition("raise").await?);
    ticket.transition("raise", Payload::new()).await?;
    app.assert_database_has("tickets", json!({ "id": ticket.id, "priority": 2 }))
        .await;
    assert!(priority.is([2_i64]).await?);
    assert_eq!(ticket.lifecycle(Some("stage")).state().await?, "new");
    ticket.lifecycle(Some("stage")).apply("open").await?;
    let available = ticket.lifecycle(Some("stage")).allowed_states().await?;
    assert_eq!(available, ["closed"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn freezing_blocks_transitions(app: Application) -> laravel::Result<()> {
    let (user, listing) = setup().await?;
    let handle = lifecycle_of(&listing).by(&user).because("Audit");
    assert!(handle.freeze(None).await?);
    assert!(!handle.freeze(None).await?);
    assert!(handle.is_frozen().await?);
    assert_eq!(handle.frozen_reason().await?.as_deref(), Some("Audit"));
    assert_eq!(denied_codes(&handle.apply("publish").await.unwrap_err()), ["frozen"]);
    assert!(handle.unfreeze().await?);
    assert!(!handle.unfreeze().await?);
    let until = lifecycle_for_rust_laravel::time::now() + 1.hours();
    handle.freeze(Some(until)).await?;
    assert_eq!(handle.frozen_until().await?, Some(until));
    app.travel(2.hours());
    assert!(!handle.is_frozen().await?);
    handle.apply("publish").await?;
    let error = handle.clone().because("x".repeat(1001)).freeze(None).await.unwrap_err();
    assert!(matches!(error, LifecycleError::InvalidUsage(_)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn quotas_cap_a_state_per_owner(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    for _ in 0..5 {
        let listing = create!(Listing {
            user_id: Some(user.id),
            status: None
        })
        .await?;
        lifecycle_of(&listing).by(&user).apply("publish").await?;
    }
    let sixth = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let error = lifecycle_of(&sixth).by(&user).apply("publish").await.unwrap_err();
    assert_eq!(denied_codes(&error), ["quota_exceeded"]);
    let other = create!(User { name: "Bo" }).await?;
    let theirs = create!(Listing {
        user_id: Some(other.id),
        status: None
    })
    .await?;
    lifecycle_of(&theirs).by(&other).apply("publish").await?;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_available_transitions_list_their_decisions(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    let allowed = lifecycle_of(&listing).by(&user).allowed_transitions(false).await?;
    let names: Vec<&str> = allowed.iter().map(|transition| transition.name.as_str()).collect();
    assert_eq!(names, ["close", "archive"]);
    let all = lifecycle_of(&listing).by(&user).allowed_transitions(true).await?;
    assert_eq!(all.len(), 3);
    assert_eq!(
        lifecycle_of(&listing).by(&user).allowed_states().await?,
        ["closed", "archived"]
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn allowing_direct_writes_covers_only_its_own_future(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (_, mut listing) = setup().await?;
    let (inside, sibling) = tokio::join!(
        allow_direct_writes(async {
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            // Jobs dispatched here carry the hidden context: the flag must not be in it.
            laravel::context::get_hidden::<u32>("lifecycle.allow_direct_writes")
        }),
        async {
            tokio::task::yield_now().await;
            update!(listing {
                status: Some("closed".to_owned())
            })
            .await
        }
    );
    assert_eq!(inside, None);
    assert!(sibling.is_err(), "a sibling future wrote the state directly");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_dropped_allow_direct_writes_closes_the_door(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (_, mut listing) = setup().await?;
    let timed_out = tokio::time::timeout(
        std::time::Duration::from_millis(10),
        allow_direct_writes(std::future::pending::<()>()),
    )
    .await;
    assert!(timed_out.is_err());
    let later = update!(listing {
        status: Some("closed".to_owned())
    })
    .await;
    assert!(
        later.is_err(),
        "strict writes stayed off after the allowing future was dropped"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_model_without_the_write_guard_still_refuses_direct_writes(app: Application) -> laravel::Result<()> {
    let _ = &app;
    // `Ticket` doesn't call `guard_state_writes` from `Hooks::updating`.
    let mut ticket = create!(Ticket {
        priority: None,
        stage: None
    })
    .await?;
    let error = update!(ticket {
        stage: Some("open".to_owned())
    })
    .await
    .unwrap_err();
    assert!(error.to_string().contains("[stage]"), "{error}");
    let history = lifecycle_of(&ticket).on("stage").history(5).await?;
    assert!(history.iter().all(|row| row.kind != TransitionKind::Adopted));
    allow_direct_writes(async {
        update!(ticket {
            stage: Some("closed".to_owned())
        })
        .await
    })
    .await?;
    let history = lifecycle_of(&ticket).on("stage").history(5).await?;
    assert_eq!(
        (history[0].kind, history[0].to.as_str()),
        (TransitionKind::Adopted, "closed")
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_actor_named_by_its_canonical_digits_is_recorded(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    // The owner, named by the string "5": the authorize rule sees them and history records them.
    let owner = ModelRef::new("User", user.id.to_string());
    lifecycle_of(&listing).by_ref(owner).apply("publish").await?;
    let history = lifecycle_of(&listing).history(1).await?;
    assert_eq!(history[0].actor, Some(ModelRef::new("User", user.id)));
    Ok(())
}

fn small_context() -> Application {
    common::configure()
        .with_env("LIFECYCLE_HISTORY_MAX_CONTEXT_BYTES", "1024")
        .create()
}

#[laravel::test(app = small_context)]
async fn the_context_size_is_measured_as_php_encodes_it(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (user, listing) = setup().await?;
    let handle = lifecycle_of(&listing).by(&user);
    handle.apply("publish").await?;
    // 800 bytes of UTF-8, but PHP's `json_encode` writes each `ž` as `ž`: 2400 bytes.
    let mut wide = Payload::new();
    wide.insert("note".to_owned(), json!("ž".repeat(400)));
    let error = handle.clone().with(wide).apply("close").await.unwrap_err();
    assert_eq!(denied_codes(&error), ["invalid_payload"]);
    let mut fits = Payload::new();
    fits.insert("note".to_owned(), json!("x".repeat(500)));
    handle.clone().with(fits).apply("close").await?;
    Ok(())
}
