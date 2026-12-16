//! Writes the engine makes on the subject's behalf (handlers, hooks, compensations) are not
//! host writes: they never adopt the row mid-transition.

#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use lifecycle_for_rust_laravel::SoftDeletable;
use lifecycle_for_rust_laravel::context::{RollbackContext, TransitionContext, TransitionHandler};
use lifecycle_for_rust_laravel::enums::TransitionKind;
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleError, LifecycleSubject, Lifecycles, lifecycle_of,
};

/// A listing row whose active state follows its `expires_at` column.
#[model(table = "listings", morph = "ttl_listing")]
pub struct TtlListing {
    /// The key.
    pub id: i64,
    /// The title.
    #[default]
    pub title: String,
    /// The lifecycle column.
    pub status: Option<String>,
    /// The expiry the active state follows.
    pub expires_at: Option<Timestamp>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it last changed.
    pub updated_at: Option<Timestamp>,
}

/// Saves the expiry column through the model while the transition runs.
struct SetExpiry;

#[package_toolkit_for_rust_laravel::async_trait]
impl TransitionHandler for SetExpiry {
    async fn handle(&self, context: &TransitionContext) -> laravel::Result<()> {
        let id = context.subject.id().unwrap_or_default();
        let mut listing = TtlListing::find(id).await?.ok_or_else(|| laravel::abort(404))?;
        let expires_at = Some(Timestamp::now() + 2.hours());
        update!(listing { expires_at: expires_at }).await?;
        Ok(())
    }
}

/// A compensation that writes the state column straight to the table.
struct Clobber;

#[package_toolkit_for_rust_laravel::async_trait]
impl TransitionHandler for Clobber {
    async fn handle(&self, _context: &TransitionContext) -> laravel::Result<()> {
        Ok(())
    }

    fn compensates(&self) -> bool {
        true
    }

    async fn compensate(&self, context: &RollbackContext) -> laravel::Result<()> {
        laravel::db::table("listings")
            .filter(laravel::db::col("id").eq(context.subject.id().unwrap_or_default()))
            .update(laravel::db::Values::new().set("status", "expired"))
            .await?;
        Ok(())
    }
}

struct TtlLifecycle;

impl Definition for TtlLifecycle {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle.states(["draft", "active", "expired"]).initial("draft");
        lifecycle
            .state("active")
            .expires_at_attribute("expires_at")
            .expires_via("expire");
        lifecycle
            .transition("publish")
            .from(["draft"])
            .to("active")
            .allow_system()
            .handled_by(SetExpiry);
        lifecycle
            .transition("launch")
            .from(["draft"])
            .to("active")
            .allow_system()
            .reversible()
            .handled_by(Clobber);
        lifecycle
            .transition("expire")
            .from(["active"])
            .to("expired")
            .system_only();
    }
}

impl SoftDeletable for TtlListing {}

impl LifecycleSubject for TtlListing {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("status", &TtlLifecycle);
    }
}

fn app() -> Application {
    common::configure_with(lifecycle_for_rust_laravel::LifecycleServiceProvider::new().subject::<TtlListing>()).create()
}

#[laravel::test(app = app)]
async fn a_handler_saving_the_expiry_column_does_not_adopt_the_row(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let listing = create!(TtlListing { title: "lamp", .. }).await?;
    lifecycle_of(&listing).as_system().apply("publish").await?;
    let mut history = lifecycle_of(&listing).history(10).await?;
    history.reverse();
    let rows: Vec<(TransitionKind, i64)> = history.iter().map(|row| (row.kind, row.version)).collect();
    assert_eq!(rows, [(TransitionKind::Initial, 1), (TransitionKind::Transition, 2)]);
    Ok(())
}

#[laravel::test(app = app)]
async fn a_compensation_that_writes_the_state_column_is_refused(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let listing = create!(TtlListing { title: "lamp", .. }).await?;
    let handle = lifecycle_of(&listing).as_system();
    handle.apply("launch").await?;
    let error = handle.rollback(false).await;
    assert!(
        matches!(error, Err(LifecycleError::DirectStateWrite { .. })),
        "{error:?}"
    );
    assert_eq!(handle.state().await?, "active", "the rollback was not committed");
    Ok(())
}
