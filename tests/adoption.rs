//! Adopting rows that were written without the engine, and the tenant-context hook.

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

use common::{Listing, User};
use laravel::db;
use laravel::model::create;
use laravel::queue;
use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::context::Subject;
use lifecycle_for_rust_laravel::data::{AdoptAllRequest, SweepOptions};
use lifecycle_for_rust_laravel::jobs::RunScheduledTransitionJob;
use lifecycle_for_rust_laravel::{
    LifecycleError, RestoresSubjectContext, SubjectWork, TransitionKind, lifecycle, lifecycle_of,
};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::json;

async fn raw_listing(status: Option<&str>) -> laravel::Result<i64> {
    db::table("listings")
        .insert_get_id(
            db::Values::new()
                .set("status", status.map(ToOwned::to_owned))
                .set("title", "raw"),
            "id",
        )
        .await
}

#[laravel::test(app = common::create)]
async fn adopting_writes_the_record_and_its_expiry(app: Application) -> laravel::Result<()> {
    let id = raw_listing(Some("active")).await?;
    let subject = ModelRef::new("listing", id);
    assert!(lifecycle().await?.adopt(subject.clone(), None).await?);
    assert!(!lifecycle().await?.adopt(subject.clone(), None).await?);
    let listing = Listing::query()
        .filter(Listing::id.eq(id))
        .first()
        .await?
        .unwrap_or_else(|| panic!());
    let history = lifecycle_of(&listing).history(5).await?;
    assert_eq!(history[0].kind, TransitionKind::Adopted);
    assert!(lifecycle_of(&listing).expires_at().await?.is_some());
    app.assert_database_has("lifecycle_states", json!({ "subject_id": id, "state": "active" }))
        .await;
    Ok(())
}

#[laravel::test(app = common::create)]
async fn adopting_every_row_reports_skips(app: Application) -> laravel::Result<()> {
    let _ = &app;
    raw_listing(Some("draft")).await?;
    raw_listing(Some("closed")).await?;
    raw_listing(None).await?;
    let report = lifecycle()
        .await?
        .adopt_all(AdoptAllRequest::new("listing").chunk(1).without_expiry())
        .await?;
    assert_eq!(report.adopted, 3);
    assert_eq!(report.skipped.len(), 0);
    raw_listing(Some("bogus")).await?;
    let error = lifecycle()
        .await?
        .adopt_all(AdoptAllRequest::new("listing"))
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::UnknownState { .. }), "{error}");
    let error = lifecycle()
        .await?
        .adopt_all(AdoptAllRequest::new("ghost"))
        .await
        .unwrap_err();
    assert!(matches!(error, LifecycleError::UnknownLifecycle(_)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_sweep_queues_one_job_per_schedule(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let queue = queue::fake();
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    app.travel(40 * 24.hours());
    let options = SweepOptions {
        queue: Some(true),
        skip_warnings: true,
        ..SweepOptions::default()
    };
    assert_eq!(lifecycle().await?.run_due_schedules(options.clone()).await?.queued, 1);
    assert_eq!(lifecycle().await?.run_due_schedules(options).await?.skipped, 1);
    queue.assert_pushed_times::<RunScheduledTransitionJob>(1);
    let schedule_id = queue.pushed::<RunScheduledTransitionJob>()[0].job().schedule_id;
    drop(queue);
    app.job(RunScheduledTransitionJob { schedule_id })
        .await
        .assert_succeeded();
    assert_eq!(lifecycle_of(&listing).state().await?, "expired");
    Ok(())
}

#[derive(Default)]
struct Tenants {
    entered: AtomicUsize,
    left: AtomicUsize,
    gone: bool,
    broken: bool,
}

#[async_trait]
impl RestoresSubjectContext for Tenants {
    async fn enter(&self, subject: &Subject) -> Result<(), LifecycleError> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        if self.broken {
            return Err(LifecycleError::InvalidUsage("The tenant lookup failed.".to_owned()));
        }
        if self.gone {
            return Err(LifecycleError::SubjectContextUnavailable(format!(
                "{:?}",
                subject.reference
            )));
        }
        Ok(())
    }

    async fn leave(&self, _subject: &Subject) {
        self.left.fetch_add(1, Ordering::SeqCst);
    }
}

#[laravel::test(app = common::create)]
async fn the_tenant_hook_wraps_background_work(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let tenants = Arc::new(Tenants::default());
    app.swap_as(Arc::clone(&tenants) as Arc<dyn RestoresSubjectContext>);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    app.travel(40 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.executed, 1);
    assert!(tenants.entered.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        tenants.entered.load(Ordering::SeqCst),
        tenants.left.load(Ordering::SeqCst)
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_missing_tenant_puts_the_schedule_off(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    app.swap_as(Arc::new(Tenants {
        gone: true,
        ..Tenants::default()
    }) as Arc<dyn RestoresSubjectContext>);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    app.travel(40 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.context_missing, 1, "{result:?}");
    app.assert_database_has(
        "lifecycle_schedules",
        json!({ "last_denial": "context_missing", "status": "pending" }),
    )
    .await;
    let raw = raw_listing(Some("closed")).await?;
    let report = lifecycle().await?.adopt_all(AdoptAllRequest::new("listing")).await?;
    assert_eq!(report.adopted, 0);
    assert!(report.skipped.contains(&ModelRef::new("listing", raw)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn retrying_reports_a_failing_tenant_hook_and_skips_a_missing_tenant(app: Application) -> laravel::Result<()> {
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    let id: i64 = db::table("lifecycle_schedules").value("id").await?.unwrap_or_default();
    db::table("lifecycle_schedules")
        .filter(db::col("id").eq(id))
        .update(
            db::Values::new()
                .set("status", "failed")
                .set("pending_slot", Option::<String>::None),
        )
        .await?;
    app.swap_as(Arc::new(Tenants {
        broken: true,
        ..Tenants::default()
    }) as Arc<dyn RestoresSubjectContext>);
    let error = lifecycle().await?.retry_schedule(id).await.unwrap_err();
    assert!(matches!(error, LifecycleError::InvalidUsage(_)), "{error:?}");
    app.swap_as(Arc::new(Tenants {
        gone: true,
        ..Tenants::default()
    }) as Arc<dyn RestoresSubjectContext>);
    assert!(!lifecycle().await?.retry_schedule(id).await?);
    Ok(())
}

/// A hook that scopes the work itself (overriding `within`) but forgets to run it.
struct Forgetful;

#[async_trait]
impl RestoresSubjectContext for Forgetful {
    async fn enter(&self, _subject: &Subject) -> Result<(), LifecycleError> {
        Ok(())
    }

    async fn within(&self, _subject: &Subject, work: SubjectWork<'_>) -> Result<(), LifecycleError> {
        drop(work);
        Ok(())
    }
}

#[laravel::test(app = common::create)]
async fn a_hook_that_skips_the_work_is_a_usage_error(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    app.swap_as(Arc::new(Forgetful) as Arc<dyn RestoresSubjectContext>);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    app.travel(40 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.executed, 0, "{result:?}");
    assert_eq!(lifecycle_of(&listing).state().await?, "active");
    Ok(())
}
