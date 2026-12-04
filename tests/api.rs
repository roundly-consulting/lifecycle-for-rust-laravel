//! The raw manager API with request structs, enum helpers, error metadata and quota scopes.

// `#[laravel::test]` runs only async fns, and these need the application (translations) without awaiting.
#![allow(clippy::unused_async)]

mod common;

use common::{Listing, User};
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::data::{AvailableTransitionsQuery, Payload};
use lifecycle_for_rust_laravel::enums::{DenialCode, ScheduleOutcome, ScheduleStatus};
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleError, LifecycleSubject, Lifecycles, TransitionKind, TransitionRequest,
    lifecycle, lifecycle_of,
};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use package_toolkit_for_rust_laravel::retry_after::RetryAfter;
use serde_json::json;

#[laravel::test(app = common::create)]
async fn requests_drive_the_manager(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let subject = ModelRef::of(&listing);
    let request = TransitionRequest::to_state(subject.clone(), "active")
        .lifecycle("status")
        .by(ModelRef::of(&user))
        .because("Go")
        .with(Payload::new())
        .expecting_version(1)
        .idempotency_key("one");
    let result = lifecycle().await?.apply(request).await?;
    assert_eq!(result.to, "active");
    assert_eq!(result.record.reason.as_deref(), Some("Go"));
    let attempt = lifecycle()
        .await?
        .attempt(TransitionRequest::new(subject.clone(), "expire").as_system())
        .await?;
    assert!(attempt.succeeded);
    let query = AvailableTransitionsQuery {
        subject: Some(subject),
        system: true,
        include_denied: true,
        ..Default::default()
    };
    let available = lifecycle().await?.available(query).await?;
    assert!(available.iter().any(|transition| transition.name == "reactivate"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn denials_carry_their_wait_and_status(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let handle = lifecycle_of(&listing).by(&user);
    handle.apply("publish").await?;
    handle.apply("close").await?;
    handle.clone().because("Back").apply("reopen").await?;
    handle.apply("close").await?;
    let error = handle.clone().because("Again").apply("reopen").await.unwrap_err();
    assert!(error.retry_after().is_some_and(|wait| wait.as_secs() > 0));
    assert_eq!(laravel::Error::from(error).status(), 409);
    let decision = handle.clone().because("Again").check("reopen").await?;
    let denial = decision.find("cooldown_active").unwrap_or_else(|| panic!());
    assert_eq!(denial.denial_code(), Some(DenialCode::CooldownActive));
    assert!(denial.param("transition").is_some());
    assert_eq!(serde_json::to_value(&decision)?, decision.to_json());
    assert!(LifecycleError::UnknownLifecycle("x".to_owned()).retry_after().is_none());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn enums_label_themselves(app: Application) {
    let _ = &app;
    assert!(!TransitionKind::Rollback.is_on_effective_path());
    assert!(TransitionKind::Transition.is_reversible_kind());
    assert_eq!(TransitionKind::Expiry.to_string(), "expiry");
    assert_ne!(TransitionKind::Expiry.label(), "");
    assert_ne!(ScheduleStatus::Failed.label(), "");
    assert_ne!(ScheduleOutcome::MaxAttempts.label(), "");
    assert!(DenialCode::UnknownTransition.is_structural());
    assert!(!DenialCode::Frozen.is_structural());
}

#[laravel::test(app = common::create)]
async fn a_quota_counts_owners_without_a_value_together(app: Application) -> laravel::Result<()> {
    let _ = &app;
    for _ in 0..5 {
        let listing = create!(Listing {
            user_id: None,
            status: None
        })
        .await?;
        lifecycle_of(&listing).as_system().apply("publish").await?;
    }
    let sixth = create!(Listing {
        user_id: None,
        status: None
    })
    .await?;
    assert!(
        lifecycle_of(&sixth)
            .as_system()
            .check("publish")
            .await?
            .has("quota_exceeded")
    );
    Ok(())
}

struct Scoped;

impl Definition for Scoped {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle
            .states(["new", "open", "shut"])
            .initial("new")
            .terminal(["shut"]);
        lifecycle
            .state("open")
            .quota(0, ["priority"])
            .quota_named(3, ["team_id"], "per_team")
            .stamps(["opened_at"]);
        lifecycle.transition("open").from(["new"]).to("open");
        lifecycle.transition("shut").from(["*"]).to("shut");
    }
}

#[model(table = "tickets", morph = "scoped_ticket")]
struct ScopedTicket {
    id: i64,
    priority: Option<i64>,
    stage: Option<String>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl LifecycleSubject for ScopedTicket {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("stage", &Scoped);
    }
}

fn scoped() -> Application {
    common::configure_with(common::provider().subject::<ScopedTicket>()).create()
}

#[laravel::test(app = scoped)]
async fn a_quota_on_a_missing_column_is_reported(app: Application) -> laravel::Result<()> {
    let ticket = create!(ScopedTicket {
        priority: Some(1),
        stage: None
    })
    .await?;
    let error = lifecycle_of(&ticket).apply("open").await.unwrap_err();
    assert!(
        matches!(error, LifecycleError::QuotaScope(_)) || error.decision().is_some_and(|d| d.has("quota_exceeded")),
        "{error}"
    );
    app.command("lifecycle:validate scoped_ticket")
        .await
        .assert_exit_code(1)
        .assert_output_contains("team_id");
    app.command("lifecycle:validate --strict").await.assert_exit_code(1);
    let other = create!(ScopedTicket {
        priority: Some(2),
        stage: None
    })
    .await?;
    lifecycle_of(&other).apply("shut").await?;
    app.command(&format!("lifecycle:show scoped_ticket {}", other.id))
        .await
        .assert_successful();
    app.assert_database_has("tickets", json!({ "id": other.id, "stage": "shut" }))
        .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn show_reports_frozen_and_uninitialised_subjects(app: Application) -> laravel::Result<()> {
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing)
        .because("Audit")
        .freeze(Some(lifecycle_for_rust_laravel::time::now() + 1.hours()))
        .await?;
    app.command(&format!("lifecycle:show listing {}", listing.id))
        .await
        .assert_successful()
        .assert_output_contains("until ");
    let raw = laravel::db::table("listings")
        .insert_get_id(
            laravel::db::Values::new()
                .set("title", "raw")
                .set("status", None::<String>),
            "id",
        )
        .await?;
    app.command(&format!("lifecycle:show listing {raw}"))
        .await
        .assert_successful()
        .assert_output_contains("not initialised");
    Ok(())
}

#[laravel::test]
async fn validate_without_subjects_says_so() {
    let app = common::configure_with(lifecycle_for_rust_laravel::LifecycleServiceProvider::new()).create();
    app.command("lifecycle:validate").await.assert_successful();
    app.command("lifecycle:validate --strict").await.assert_exit_code(1);
}
