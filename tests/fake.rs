//! The fake: records every call and forwards it to the real engine.

// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use std::sync::Arc;

use common::{Listing, User};
use laravel::model::create;
use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::data::{PruneOptions, SweepOptions};
use lifecycle_for_rust_laravel::enums::DenialCode;
use lifecycle_for_rust_laravel::{Interval, LifecycleApi, LifecycleFake, lifecycle, lifecycle_of};
use package_toolkit_for_rust_laravel::reference::ModelRef;

fn faked(app: &Application) -> Arc<LifecycleFake> {
    let fake = Arc::new(LifecycleFake::default());
    app.swap_as(Arc::clone(&fake) as Arc<dyn LifecycleApi>);
    fake
}

#[laravel::test(app = common::create)]
async fn the_fake_records_and_forwards(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let subject = ModelRef::of(&listing);
    fake.assert_nothing_transitioned();
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    fake.assert_transitioned(&subject, Some("publish"));
    fake.assert_transitioned_to(&subject, "active");
    fake.assert_not_transitioned(&subject, Some("close"));
    assert_eq!(lifecycle_of(&listing).state().await?, "active");

    lifecycle_of(&listing).freeze(None).await?;
    fake.assert_frozen(&subject);
    lifecycle_of(&listing).unfreeze().await?;
    fake.assert_unfrozen(&subject);

    lifecycle_of(&listing).extend(Interval::days(1)).await?;
    fake.assert_expiry_changed(&subject, None);

    lifecycle().await?.sweep(None, None).await?;
    fake.assert_swept(Some(1));
    lifecycle().await?.send_expiry_warnings(SweepOptions::default()).await?;
    fake.assert_warned(Some(1));
    lifecycle()
        .await?
        .prune(PruneOptions {
            history_older_than_days: Some(30),
            ..PruneOptions::default()
        })
        .await?;
    fake.assert_pruned();
    lifecycle_of(&listing).by(&user).rollback(false).await?;
    fake.assert_rolled_back(&subject);
    fake.assert_nothing_scheduled();
    fake.assert_nothing_cancelled();
    fake.assert_nothing_retried();
    fake.assert_nothing_adopted();
    assert_ne!(fake.recorded().len(), 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_denies_on_request(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let subject = ModelRef::of(&listing);
    fake.deny_next("publish", DenialCode::GuardFailed, Some("Not today"));
    let error = lifecycle_of(&listing).by(&user).apply("publish").await.unwrap_err();
    assert_eq!(
        error.decision().map(lifecycle_for_rust_laravel::Decision::messages),
        Some(vec!["Not today".to_owned()])
    );
    fake.assert_transition_denied(&subject, Some("publish"), Some(DenialCode::GuardFailed));
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    fake.deny("close", DenialCode::Frozen, None);
    assert!(!lifecycle_of(&listing).by(&user).can("close").await?);
    assert!(lifecycle_of(&listing).by(&user).apply("close").await.is_err());
    assert!(lifecycle_of(&listing).by(&user).apply("close").await.is_err());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_covers_schedules_and_adoption(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    fake.assert_not_swept();
    fake.assert_not_warned();
    fake.assert_not_pruned();
    fake.assert_no_expiry_changed();
    fake.assert_nothing_frozen();
    fake.assert_nothing_unfrozen();
    fake.assert_nothing_rolled_back();
    let ticket = create!(common::Ticket {
        priority: None,
        stage: None
    })
    .await?;
    let subject = ModelRef::of(&ticket);
    let stage = lifecycle_of(&ticket).on("stage");
    stage.apply("open").await?;
    let at = lifecycle_for_rust_laravel::time::now() + 1.hours();
    stage.schedule("close", at).await?;
    fake.assert_scheduled(&subject, "close", Some(at));
    stage.cancel_scheduled("close").await?;
    fake.assert_schedule_cancelled(&subject, Some("close"));
    lifecycle().await?.retry_schedule(999_999).await?;
    fake.assert_schedule_retried(None);
    lifecycle()
        .await?
        .adopt(subject.clone(), Some("stage".to_owned()))
        .await?;
    fake.assert_adopted(Some(&subject));
    lifecycle_of(&ticket).on("stage").check("close").await?;
    lifecycle_of(&ticket).on("stage").allowed_transitions(true).await?;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_denial_follows_the_transition_however_it_is_reached(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let subject = ModelRef::of(&listing);
    fake.deny_next("publish", DenialCode::GuardFailed, None);
    let error = lifecycle_of(&listing)
        .by(&user)
        .transition_to("active")
        .await
        .unwrap_err();
    assert_eq!(
        error.decision().map(lifecycle_for_rust_laravel::Decision::codes),
        Some(vec!["guard_failed".to_owned()])
    );
    fake.assert_transition_denied(&subject, Some("publish"), None);
    assert_eq!(lifecycle_of(&listing).state().await?, "draft");

    fake.deny("publish", DenialCode::GuardFailed, None);
    let at = lifecycle_for_rust_laravel::time::now() + 1.hours();
    let error = lifecycle_of(&listing)
        .as_system()
        .schedule("publish", at)
        .await
        .unwrap_err();
    assert_eq!(
        error.decision().map(lifecycle_for_rust_laravel::Decision::codes),
        Some(vec!["guard_failed".to_owned()])
    );
    assert_eq!(lifecycle_of(&listing).scheduled().await?, []);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_structural_refusal_comes_before_the_fake_denial(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    fake.deny_next("close", DenialCode::GuardFailed, None);
    // `close` leaves `active` only: PHP resolves the transition first and refuses it as such.
    let decision = lifecycle_of(&listing).by(&user).check("close").await?;
    assert_eq!(decision.codes(), ["not_from_current_state"]);
    let error = lifecycle_of(&listing).by(&user).apply("close").await.unwrap_err();
    assert_eq!(
        error.decision().map(lifecycle_for_rust_laravel::Decision::codes),
        Some(vec!["not_from_current_state".to_owned()])
    );
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    // The structural refusal didn't use up the one-shot denial.
    let error = lifecycle_of(&listing).by(&user).apply("close").await.unwrap_err();
    assert_eq!(
        error.decision().map(lifecycle_for_rust_laravel::Decision::codes),
        Some(vec!["guard_failed".to_owned()])
    );
    Ok(())
}

fn denial_codes(error: &lifecycle_for_rust_laravel::LifecycleError) -> Vec<String> {
    error
        .decision()
        .map_or_default(lifecycle_for_rust_laravel::Decision::codes)
}

#[laravel::test(app = common::create)]
async fn an_apply_only_denial_comes_before_the_fake_denial(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let handle = lifecycle_of(&listing).by(&user);
    handle.apply("publish").await?;
    handle.apply("close").await?;
    fake.deny_next("reopen", DenialCode::GuardFailed, None);
    let error = handle.apply("reopen").await.unwrap_err();
    assert_eq!(denial_codes(&error), ["reason_required"]);
    // The real refusal didn't use up the one-shot denial.
    let error = handle.clone().because("Back on").apply("reopen").await.unwrap_err();
    assert_eq!(denial_codes(&error), ["guard_failed"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_real_schedule_refusal_comes_before_the_fake_denial(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let at = laravel::time::Timestamp::now() + laravel::time::ToSpan::hours(2);
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    fake.deny_next("close", DenialCode::GuardFailed, None);
    // `close` doesn't allow the system, so it can't be scheduled at all.
    let error = lifecycle_of(&listing)
        .as_system()
        .schedule("close", at)
        .await
        .unwrap_err();
    assert_eq!(denial_codes(&error), ["system_not_allowed"]);
    fake.deny_next("expire", DenialCode::GuardFailed, None);
    let error = lifecycle_of(&listing)
        .by(&user)
        .schedule("expire", at)
        .await
        .unwrap_err();
    assert_eq!(denial_codes(&error), ["system_only"]);
    let error = lifecycle_of(&listing)
        .as_system()
        .schedule("expire", at)
        .await
        .unwrap_err();
    assert_eq!(denial_codes(&error), ["guard_failed"]);
    let scheduled = lifecycle_of(&listing).scheduled().await?;
    assert!(
        scheduled
            .iter()
            .all(|row| row.kind == lifecycle_for_rust_laravel::enums::ScheduleKind::Expiry),
        "{scheduled:?}"
    );
    // The `close` one-shot is still armed.
    let error = lifecycle_of(&listing).by(&user).apply("close").await.unwrap_err();
    assert_eq!(denial_codes(&error), ["guard_failed"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_keeps_the_real_denials_of_available_transitions(app: Application) -> laravel::Result<()> {
    let fake = faked(&app);
    let owner = create!(User { name: "Ada" }).await?;
    let stranger = create!(User { name: "Bob" }).await?;
    let listing = create!(Listing {
        user_id: Some(owner.id),
        status: None
    })
    .await?;
    let real: Vec<_> = lifecycle_of(&listing)
        .by(&stranger)
        .allowed_transitions(true)
        .await?
        .into_iter()
        .filter(|transition| transition.name == "publish")
        .collect();
    assert!(!real.is_empty() && !real[0].allowed);
    fake.deny_next("publish", DenialCode::GuardFailed, None);
    let faked: Vec<_> = lifecycle_of(&listing)
        .by(&stranger)
        .allowed_transitions(true)
        .await?
        .into_iter()
        .filter(|transition| transition.name == "publish")
        .collect();
    assert_eq!(faked, real);
    Ok(())
}
