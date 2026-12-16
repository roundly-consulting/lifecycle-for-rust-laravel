//! Every rule of a transition and a state, on a definition that uses them all.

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
use std::sync::atomic::{AtomicUsize, Ordering};

use common::User;
use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::SoftDeletable;
use lifecycle_for_rust_laravel::context::{
    Guard, RollbackContext, StateHook, StateHookContext, TransitionContext, TransitionHandler,
};
use lifecycle_for_rust_laravel::data::{Denial, Payload};
use lifecycle_for_rust_laravel::definition::Ttl;
use lifecycle_for_rust_laravel::enums::{DenialCode, RateLimitScope};
use lifecycle_for_rust_laravel::enums::{ScheduleKind, ScheduleStatus};
use lifecycle_for_rust_laravel::events::ScheduledTransitionFailed;
use lifecycle_for_rust_laravel::models::{LifecycleSchedule, LifecycleState, LifecycleTransition};
use lifecycle_for_rust_laravel::{
    Definition, Interval, LifecycleBuilder, LifecycleError, LifecycleSubject, Lifecycles, failed_schedules, lifecycle,
    lifecycle_of,
};
use package_toolkit_for_rust_laravel::async_trait;
use serde_json::json;

static HANDLED: AtomicUsize = AtomicUsize::new(0);
static COMPENSATED: AtomicUsize = AtomicUsize::new(0);
static ENTERED: AtomicUsize = AtomicUsize::new(0);

struct Pricey;

#[async_trait]
impl Guard for Pricey {
    async fn check(&self, context: &TransitionContext) -> laravel::Result<Option<Denial>> {
        let price = context.subject.get::<i64>("price").unwrap_or(0);
        Ok((price > 100).then(|| Denial::code(DenialCode::GuardFailed, vec![]).with_message("Too pricey")))
    }
}

struct Charge;

#[async_trait]
impl TransitionHandler for Charge {
    async fn handle(&self, _context: &TransitionContext) -> laravel::Result<()> {
        HANDLED.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn compensates(&self) -> bool {
        true
    }

    async fn compensate(&self, _context: &RollbackContext) -> laravel::Result<()> {
        COMPENSATED.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Entered;

#[async_trait]
impl StateHook for Entered {
    async fn run(&self, _context: &StateHookContext) -> laravel::Result<()> {
        ENTERED.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct GadgetLifecycle;

impl Definition for GadgetLifecycle {
    // One definition that uses every rule, on purpose.
    #[allow(clippy::too_many_lines)]
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle
            .states(["idle", "running", "paused", "done", "gone"])
            .initial("idle")
            .terminal(["gone"]);
        lifecycle.label("Gadget").meta(json!({ "icon": "gear" }));
        lifecycle.when(|context| context.reason.as_deref() != Some("veto"));
        lifecycle
            .state("idle")
            .label_with(|| "Idle".to_owned())
            .meta(json!({ "color": "grey" }));
        lifecycle
            .state("running")
            .min_dwell("10 minutes")
            .on_enter(Entered)
            .on_exit_fn(|_| Ok(()))
            .ttl_with(|_| Some(Ttl::After(Interval::days(1))))
            .expires_via("drop")
            .stamps(["started_at"])
            .quota_with(|_| 2, ["owner_id"]);
        lifecycle
            .state("paused")
            .sealed_after("1 day")
            .expires_at_attribute("expires_on")
            .expires_via("drop");
        lifecycle
            .transition("start")
            .from(["idle"])
            .to("running")
            .label("Start")
            .meta(json!({ "danger": false }))
            .requires_actor()
            .actors(["User"])
            .actor(|actor, subject| {
                subject
                    .get::<i64>("owner_id")
                    .is_some_and(|owner| actor.id == owner.into())
            })
            .handled_by(Charge)
            .snapshots(["price"])
            .not_before("opens_at", Some("-1 hour"))
            .not_after_with(
                |subject| {
                    subject.get::<String>("closes_at").and_then(|at| {
                        at.replace(' ', "T")
                            .parse::<Timestamp>()
                            .ok()
                            .or_else(|| format!("{}Z", at.replace(' ', "T")).parse().ok())
                    })
                },
                None,
            )
            .rate_limit(2, "1 minute", RateLimitScope::Actor)
            .required_fields(["code"])
            .sensitive(["code"])
            .when_with(
                |context| context.payload.get("code") != Some(&json!("bad")),
                "bad_code",
                Some("Bad code"),
            );
        lifecycle
            .transition("pause")
            .from(["running"])
            .to("paused")
            .ignores_freeze()
            .handled_by_fn(|_| Ok(()))
            .reversible_without_compensation()
            .guard(Pricey);
        lifecycle
            .transition("resume")
            .from(["paused"])
            .to("running")
            .ignores_min_dwell()
            .reversible_within("1 hour")
            .rollback_authorize(async |context| context.actor.is_some())
            .rollback_guard(Pricey);
        lifecycle
            .transition("finish")
            .from_any_except(["gone", "done"])
            .to("done")
            .requires_reason_min(5);
        lifecycle
            .transition("drop")
            .from(["*"])
            .to("gone")
            .system_only()
            .ignores_seal()
            .ignores_min_dwell();
        lifecycle.transition("restart").from(["done"]).to("idle");
        lifecycle
            .transition("halt")
            .from(["running"])
            .to("paused")
            .allow_system()
            .ignores_min_dwell()
            .guard(Pricey);
        lifecycle
            .transition("crash")
            .from(["running"])
            .to("done")
            .allow_system()
            .ignores_min_dwell()
            .irreversible()
            .handled_by_fn(|_| Err(laravel::Error::msg("boom")));
    }
}

#[model(table = "gadgets", morph = "gadget")]
struct Gadget {
    id: i64,
    owner_id: Option<i64>,
    state: Option<String>,
    #[default]
    price: i64,
    opens_at: Option<Timestamp>,
    closes_at: Option<Timestamp>,
    started_at: Option<Timestamp>,
    expires_on: Option<Timestamp>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl SoftDeletable for Gadget {}

impl LifecycleSubject for Gadget {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("state", &GadgetLifecycle);
    }
}

fn create_app() -> Application {
    common::configure_with(common::provider().subject::<Gadget>())
        .with_env("LIFECYCLE_SCHEDULES_MAX_ATTEMPTS", "2")
        .create()
}

fn code(value: &str) -> Payload {
    let mut payload = Payload::new();
    payload.insert("code".to_owned(), json!(value));
    payload
}

fn codes(error: &LifecycleError) -> Vec<String> {
    error
        .decision()
        .map_or_default(lifecycle_for_rust_laravel::Decision::codes)
}

async fn gadget(owner: &User, price: i64) -> laravel::Result<Gadget> {
    let now = lifecycle_for_rust_laravel::time::now();
    create!(Gadget {
        owner_id: Some(owner.id),
        state: None,
        price,
        opens_at: Some(now),
        closes_at: Some(now + 1.hours()),
    })
    .await
}

#[laravel::test(app = create_app)]
async fn actor_and_input_rules_apply(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let owner = create!(User { name: "Ada" }).await?;
    let stranger = create!(User { name: "Eve" }).await?;
    let item = gadget(&owner, 10).await?;
    let handle = lifecycle_of(&item);
    assert_eq!(
        codes(&handle.clone().with(code("ok")).apply("start").await.unwrap_err()),
        ["actor_required"]
    );
    assert_eq!(
        codes(
            &handle
                .clone()
                .by(&stranger)
                .with(code("ok"))
                .apply("start")
                .await
                .unwrap_err()
        ),
        ["actor_not_allowed"]
    );
    let error = handle.clone().by(&owner).apply("start").await.unwrap_err();
    assert_eq!(codes(&error), ["invalid_payload"]);
    let error = handle
        .clone()
        .by(&owner)
        .with(code("bad"))
        .apply("start")
        .await
        .unwrap_err();
    assert_eq!(
        error
            .decision()
            .and_then(|decision| decision.first().map(|denial| denial.code.clone())),
        Some("bad_code".to_owned())
    );
    assert_eq!(
        codes(
            &handle
                .clone()
                .by(&owner)
                .because("veto")
                .with(code("ok"))
                .apply("start")
                .await
                .unwrap_err()
        ),
        ["guard_failed"]
    );
    let result = handle.clone().by(&owner).with(code("ok")).apply("start").await?;
    assert!(
        !result.record.context.contains_key("code"),
        "sensitive values are never stored"
    );
    assert_eq!(
        result
            .record
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.get("before"))
            .map(|before| before["price"].clone()),
        Some(json!(10))
    );
    assert!(HANDLED.load(Ordering::SeqCst) >= 1);
    assert!(ENTERED.load(Ordering::SeqCst) >= 1);
    app.assert_database_has("gadgets", json!({ "id": item.id, "state": "running" }))
        .await;
    assert!(lifecycle_of(&item).expires_at().await?.is_some());
    Ok(())
}

#[laravel::test(app = create_app)]
async fn deadlines_dwell_and_seal_apply(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let owner = create!(User { name: "Ada" }).await?;
    let late = gadget(&owner, 10).await?;
    app.travel(2.hours());
    let error = lifecycle_of(&late)
        .by(&owner)
        .with(code("ok"))
        .apply("start")
        .await
        .unwrap_err();
    assert_eq!(codes(&error), ["deadline_passed"]);
    let early = create!(Gadget {
        owner_id: Some(owner.id),
        state: None,
        price: 1,
        opens_at: Some(lifecycle_for_rust_laravel::time::now() + 5.hours()),
        closes_at: None,
    })
    .await?;
    let decision = lifecycle_of(&early).by(&owner).with(code("ok")).check("start").await?;
    assert!(decision.has("not_yet_available"));
    assert!(decision.retry_after.is_some());
    let item = gadget(&owner, 10).await?;
    let handle = lifecycle_of(&item).by(&owner);
    handle.clone().with(code("ok")).apply("start").await?;
    assert_eq!(
        codes(&handle.apply("pause").await.unwrap_err()),
        ["min_dwell_not_reached"]
    );
    app.travel(11.minutes());
    handle.apply("pause").await?;
    handle.apply("resume").await?;
    app.travel(11.minutes());
    handle.apply("pause").await?;
    app.travel(2.days());
    assert!(handle.check("resume").await?.has("sealed"));
    lifecycle_of(&item).as_system().apply("drop").await?;
    Ok(())
}

#[laravel::test(app = create_app)]
async fn quotas_rate_limits_and_freezes_apply(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let owner = create!(User { name: "Ada" }).await?;
    for _ in 0..2 {
        let item = gadget(&owner, 1).await?;
        lifecycle_of(&item).by(&owner).with(code("ok")).apply("start").await?;
    }
    let third = gadget(&owner, 1).await?;
    let decision = lifecycle_of(&third).by(&owner).with(code("ok")).check("start").await?;
    assert!(
        decision.has("quota_exceeded") || decision.has("rate_limited"),
        "{:?}",
        decision.codes()
    );
    app.travel(2.minutes());
    let error = lifecycle_of(&third)
        .by(&owner)
        .with(code("ok"))
        .apply("start")
        .await
        .unwrap_err();
    assert_eq!(codes(&error), ["quota_exceeded"]);
    let pricey = gadget(&owner, 500).await?;
    lifecycle_of(&pricey).freeze(None).await?;
    let decision = lifecycle_of(&pricey)
        .by(&owner)
        .because("Done now")
        .check("finish")
        .await?;
    assert!(decision.has("frozen"));
    Ok(())
}

#[laravel::test(app = create_app)]
async fn guards_and_rollback_rules_apply(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let owner = create!(User { name: "Ada" }).await?;
    let item = gadget(&owner, 10).await?;
    let handle = lifecycle_of(&item).by(&owner);
    handle.clone().with(code("ok")).apply("start").await?;
    app.travel(11.minutes());
    handle.apply("pause").await?;
    handle.apply("resume").await?;
    assert!(!lifecycle_of(&item).can_rollback().await?.allowed);
    assert!(handle.can_rollback().await?.allowed);
    app.travel(2.hours());
    assert!(handle.can_rollback().await?.has("rollback_window_passed"));
    let item = gadget(&owner, 10).await?;
    let handle = lifecycle_of(&item).by(&owner);
    handle.clone().with(code("ok")).apply("start").await?;
    let before = COMPENSATED.load(Ordering::SeqCst);
    handle.rollback(false).await?;
    assert!(COMPENSATED.load(Ordering::SeqCst) > before);
    assert_eq!(
        codes(&handle.clone().because("shrt").apply("finish").await.unwrap_err()),
        ["reason_required"]
    );
    handle.clone().because("Finished").apply("finish").await?;
    handle.apply("restart").await?;
    assert_eq!(handle.state().await?, "idle");
    Ok(())
}

#[laravel::test(app = create_app)]
async fn labels_and_meta_reach_the_definition(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let owner = create!(User { name: "Ada" }).await?;
    let item = gadget(&owner, 10).await?;
    let definition = lifecycle_of(&item).definition().await?;
    assert_eq!(definition.state_label("idle"), "Idle");
    assert_eq!(
        definition
            .transition("start")
            .map(lifecycle_for_rust_laravel::definition::TransitionDefinition::label),
        Some("Start".to_owned())
    );
    let _ = Arc::new(Pricey);
    Ok(())
}

async fn running(owner: &User, price: i64) -> laravel::Result<Gadget> {
    let item = gadget(owner, price).await?;
    lifecycle_of(&item).by(owner).with(code("ok")).apply("start").await?;
    Ok(item)
}

async fn set_price(item: &Gadget, price: i64) -> laravel::Result<()> {
    laravel::db::table("gadgets")
        .filter(laravel::db::col("id").eq(item.id))
        .update(laravel::db::Values::new().set("price", price))
        .await?;
    Ok(())
}

#[laravel::test(app = create_app)]
async fn a_denied_schedule_fails_and_retries(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let events = laravel::event::fake().only::<ScheduledTransitionFailed>();
    let owner = create!(User { name: "Ada" }).await?;
    let item = running(&owner, 10).await?;
    let handle = lifecycle_of(&item);
    handle.schedule("halt", common::contract_now() + 1.hours()).await?;
    set_price(&item, 500).await?;
    app.travel(2.hours());
    assert_eq!(lifecycle().await?.sweep(None, None).await?.deferred, 1);
    app.travel(10.minutes());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.failed, 1, "{result:?}");
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "transition": "halt", "outcome": "max_attempts" }),
    )
    .await;
    events.assert_dispatched::<ScheduledTransitionFailed>();
    let failed = failed_schedules(10).await?;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].last_denial.as_deref(), Some("guard_failed"));
    assert_eq!(app.command("lifecycle:show gadget 999999").await.exit_code(), 1);
    set_price(&item, 10).await?;
    assert!(handle.retry_scheduled("halt").await?);
    assert!(!lifecycle().await?.retry_schedule(failed[0].id).await?);
    assert!(!lifecycle().await?.retry_schedule(999_999).await?);
    assert_eq!(lifecycle().await?.sweep(None, None).await?.executed, 1);
    assert_eq!(handle.state().await?, "paused");
    Ok(())
}

#[laravel::test(app = create_app)]
async fn an_erroring_schedule_is_retried_then_fails(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let owner = create!(User { name: "Ada" }).await?;
    let item = running(&owner, 10).await?;
    lifecycle_of(&item)
        .schedule("crash", common::contract_now() + 1.hours())
        .await?;
    app.travel(2.hours());
    assert_eq!(lifecycle().await?.sweep(None, None).await?.errored, 1);
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "transition": "crash", "status": "pending", "attempts": 1 }),
    )
    .await;
    app.travel(1.hours());
    assert_eq!(lifecycle().await?.sweep(None, None).await?.errored, 1);
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "transition": "crash", "status": "failed", "outcome": "error" }),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create_app)]
async fn a_vanished_or_moved_subject_cancels_its_schedules(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let owner = create!(User { name: "Ada" }).await?;
    let gone = running(&owner, 10).await?;
    lifecycle_of(&gone)
        .schedule("halt", common::contract_now() + 1.hours())
        .await?;
    laravel::db::table("gadgets")
        .filter(laravel::db::col("id").eq(gone.id))
        .delete()
        .await?;
    let moved = running(&owner, 10).await?;
    lifecycle_of(&moved)
        .schedule("halt", common::contract_now() + 1.hours())
        .await?;
    laravel::db::table("gadgets")
        .filter(laravel::db::col("id").eq(moved.id))
        .update(laravel::db::Values::new().set("state", "done"))
        .await?;
    laravel::db::table("lifecycle_states")
        .filter(laravel::db::col("subject_id").eq(moved.id))
        .filter(laravel::db::col("subject_type").eq("gadget"))
        .update(laravel::db::Values::new().set("state", "done"))
        .await?;
    app.travel(2.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert!(result.cancelled >= 2, "{result:?}");
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "subject_id": gone.id, "outcome": "subject_missing" }),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create_app)]
async fn the_models_guard_their_rows(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut row = LifecycleTransition::factory().create().await?;
    assert!(
        update!(row {
            reason: Some("edit".to_owned())
        })
        .await
        .is_err()
    );
    assert!(row.clone().delete().await.is_err());
    let schedule = LifecycleSchedule::factory().create().await?;
    assert_eq!(schedule.status, ScheduleStatus::Pending);
    let mut state = LifecycleState::factory().create().await?;
    assert!(update!(state { version: -1 }).await.is_err());
    let open_without_slot = create!(LifecycleSchedule {
        subject_type: "subject",
        subject_id: 1,
        lifecycle: "status",
        kind: ScheduleKind::Transition,
        transition: "publish",
        for_state: "draft",
        status: ScheduleStatus::Pending,
        pending_slot: None,
        due_at: lifecycle_for_rust_laravel::time::now(),
    })
    .await;
    assert!(open_without_slot.is_err());
    Ok(())
}

fn long_cache_prefix() -> Application {
    common::configure_with(common::provider().subject::<common::Bouncer>())
        .with_env("CACHE_PREFIX", "p".repeat(230))
        .create()
}

// PHP's `storedRateLimitKeyLength` counts the cache store's prefix: the stored key is
// `<CACHE_PREFIX><key>:timer`.
#[laravel::test(app = long_cache_prefix)]
async fn the_rate_limit_key_length_counts_the_cache_prefix(app: Application) -> laravel::Result<()> {
    let bouncer = create!(common::Bouncer { state: None, .. }).await?;
    let user = create!(User { name: "Ada" }).await?;
    let error = lifecycle_of(&bouncer).by(&user).apply("go").await;
    assert!(
        matches!(&error, Err(LifecycleError::InvalidUsage(message)) if message.contains("rate limiter key")),
        "{error:?}"
    );
    app.command("lifecycle:validate bouncer")
        .await
        .assert_exit_code(1)
        .assert_output_contains("rate_limit_key_too_long");
    Ok(())
}
