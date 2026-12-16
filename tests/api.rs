//! The raw manager API with request structs, enum helpers, error metadata and quota scopes.

// `#[laravel::test]` runs only async fns, and these need the application (translations) without awaiting.
#![allow(clippy::unused_async)]
// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use common::{Listing, User};
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::SoftDeletable;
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

impl SoftDeletable for ScopedTicket {}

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

#[laravel::test(app = common::create)]
async fn a_subject_key_is_read_only_in_its_canonical_form(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    // "5" names the row 5, as the integer does.
    let text = ModelRef::new("listing", listing.id.to_string());
    let result = lifecycle()
        .await?
        .apply(TransitionRequest::to_state(text, "active").as_system())
        .await?;
    assert_eq!(result.to, "active");
    // "05", "+5" and " 5" would let one row answer to many keys: refused.
    for alias in [
        format!("0{}", listing.id),
        format!("+{}", listing.id),
        format!(" {}", listing.id),
    ] {
        let outcome = lifecycle()
            .await?
            .check(TransitionRequest::new(ModelRef::new("listing", alias.clone()), "close").as_system())
            .await;
        assert!(outcome.is_err(), "{alias}");
    }
    Ok(())
}

#[tokio::test]
async fn outside_an_application_the_api_is_an_error_not_a_panic() {
    use lifecycle_for_rust_laravel::data::PruneOptions;
    use lifecycle_for_rust_laravel::{LifecycleApi, LifecycleManager, due_schedules, failed_schedules};

    let needs_app = |error: &LifecycleError| error.to_string().contains("needs a running Laravel Rust application");
    let error = lifecycle().await.err().unwrap_or_else(|| panic!("resolved"));
    assert!(needs_app(&error), "{error}");
    let error = due_schedules(Timestamp::now(), 10)
        .await
        .err()
        .unwrap_or_else(|| panic!("read"));
    assert!(needs_app(&error), "{error}");
    let error = failed_schedules(10).await.err().unwrap_or_else(|| panic!("read"));
    assert!(needs_app(&error), "{error}");
    let error = LifecycleManager
        .prune(PruneOptions::default())
        .await
        .err()
        .unwrap_or_else(|| panic!("pruned"));
    assert!(needs_app(&error), "{error}");
    let request = TransitionRequest::new(ModelRef::new("listing", 1), "publish");
    let error = LifecycleManager
        .apply(request)
        .await
        .err()
        .unwrap_or_else(|| panic!("applied"));
    assert!(needs_app(&error), "{error}");
}

#[laravel::test(app = common::create)]
async fn a_refusal_becomes_a_422_with_payload_errors_under_their_own_keys(app: Application) -> laravel::Result<()> {
    use lifecycle_for_rust_laravel::LifecycleError;
    use lifecycle_for_rust_laravel::data::{Decision, Denial, FieldErrors};

    let _ = &app;
    let frozen = Denial::code(DenialCode::Frozen, vec![]).with_message("This record is frozen.");
    let invalid = Denial::code(DenialCode::InvalidPayload, vec![])
        .errors(FieldErrors::from([("note".to_owned(), vec!["Too long!".to_owned()])]));
    let refused = LifecycleError::TransitionDenied(Box::new(Decision::deny(vec![frozen.clone(), invalid])));
    let invalid_input = |error: Option<laravel::validation::ValidationError>| match error {
        Some(laravel::validation::ValidationError::Invalid(input)) => input
            .errors()
            .iter()
            .map(|(field, messages)| (field.clone(), messages.clone()))
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        invalid_input(refused.to_validation_error(Some("action"))),
        vec![
            ("action".to_owned(), vec!["This record is frozen.".to_owned()]),
            ("note".to_owned(), vec!["Too long!".to_owned()]),
        ]
    );
    let rollback = LifecycleError::RollbackDenied(Box::new(Decision::deny(vec![frozen])));
    assert_eq!(
        invalid_input(rollback.to_validation_error(None)),
        vec![("rollback".to_owned(), vec!["This record is frozen.".to_owned()])]
    );
    assert!(
        LifecycleError::InvalidUsage("x".to_owned())
            .to_validation_error(None)
            .is_none()
    );
    // Through `?`, it answers 422.
    let error: laravel::Error = refused
        .to_validation_error(None)
        .map_or_else(|| panic!("none"), Into::into);
    assert_eq!(error.status(), 422);
    Ok(())
}
