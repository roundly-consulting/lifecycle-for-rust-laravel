//! The README's usage example, run as written.

// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use common::User;
use laravel::foundation::ApplicationBuilder;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleServiceProvider, LifecycleSubject, Lifecycles, SoftDeletable, lifecycle_of,
};

#[model(table = "listings", morph = "readme_listing")]
struct Listing {
    id: i64,
    user_id: Option<i64>,
    #[default]
    title: String,
    status: Option<String>,
    published_at: Option<Timestamp>,
    expires_at: Option<Timestamp>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    deleted_at: Option<Timestamp>,
}

struct ListingLifecycle;

impl Definition for ListingLifecycle {
    #[rustfmt::skip]
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle.states(["draft", "active", "closed", "expired"]).initial("draft");

        lifecycle.state("active")
            .ttl("30 days").expires_via("expire")
            .quota(5, ["user_id"]);                 // at most 5 active listings per user

        lifecycle.transition("publish").from(["draft"]).to("active")
            .authorize(async |context| context.actor.is_some());
        lifecycle.transition("close").from(["active"]).to("closed").requires_reason();
        lifecycle.transition("expire").from(["active"]).to("expired").system_only();
    }
}

impl SoftDeletable for Listing {} // or name its `deleted_at` column

impl LifecycleSubject for Listing {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("status", &ListingLifecycle);
    }
}

fn configure() -> ApplicationBuilder {
    common::configure_with(LifecycleServiceProvider::new().subject::<Listing>())
}

fn create() -> Application {
    configure().create()
}

#[rustfmt::skip]
#[laravel::test(app = create)]
async fn the_readme_example_works(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing { user_id: Some(user.id), status: None }).await?;

    lifecycle_of(&listing).by(&user).apply("publish").await?;          // draft → active

    assert!(lifecycle_of(&listing).can("close").await?);                // true
    lifecycle_of(&listing).because("Sold elsewhere").apply("close").await?;

    lifecycle_of(&listing).rollback(false).await?;                      // undo the last transition
    let history = lifecycle_of(&listing).history(10).await?;            // who did what, when and why

    assert_eq!(lifecycle_of(&listing).state().await?, "active");
    assert_eq!(history.len(), 4);
    Ok(())
}
