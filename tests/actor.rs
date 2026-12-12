//! The request's authenticated user as the actor of a call without `by()` (the PHP
//! `lifecycle.actor.from_auth`): the `ActorFromAuth` middleware and `LIFECYCLE_ACTOR_FROM_AUTH`.

// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use common::Listing;
use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::http::Request;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::{ActorFromAuth, lifecycle_of};

/// A host user that signs in.
#[model(table = "accounts", morph = "account")]
#[derive(Authenticatable)]
pub struct Account {
    /// The key.
    pub id: i64,
    /// The sign-in name.
    #[default]
    #[auth(username)]
    pub name: String,
    /// The password hash.
    #[serde(skip)]
    pub password: PasswordHash,
    /// The remember-me token.
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
}

fn configure(from_auth: &str) -> laravel::foundation::ApplicationBuilder {
    common::configure()
        .with_envs([("LIFECYCLE_ACTOR_FROM_AUTH", from_auth.to_owned())])
        .with_auth(|auth, _| {
            auth.session::<laravel::model::Users<Account>>();
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route
                    .get("/listings/{listing}/can-publish", can_publish)
                    .middleware(ActorFromAuth::<Account>::new());
                route.get("/unwired/{listing}/can-publish", can_publish);
            });
        })
}

fn app() -> Application {
    configure("true").create()
}

fn app_without_auth_actor() -> Application {
    configure("false").create()
}

/// The listing's owner may publish: allowed only when the call has the owner as its actor.
async fn can_publish(request: Request) -> laravel::Result<&'static str> {
    let id = request
        .route("listing")
        .and_then(|id| id.parse::<i64>().ok())
        .ok_or_else(|| laravel::abort(404))?;
    let listing = Listing::query().find(id).await?.ok_or_else(|| laravel::abort(404))?;
    Ok(if lifecycle_of(&listing).can("publish").await? {
        "allowed"
    } else {
        "denied"
    })
}

async fn seed() -> laravel::Result<(Account, Account, Listing)> {
    let ada = create!(Account {
        name: "ada".to_owned(),
        password: "secret",
    })
    .await?;
    let bob = create!(Account {
        name: "bob".to_owned(),
        password: "secret",
    })
    .await?;
    let listing = create!(Listing {
        user_id: Some(ada.id),
        status: None
    })
    .await?;
    Ok((ada, bob, listing))
}

#[laravel::test(app = app)]
async fn the_authenticated_user_acts_when_the_call_names_no_actor(app: Application) -> laravel::Result<()> {
    let (ada, bob, listing) = seed().await?;
    let url = format!("/listings/{}/can-publish", listing.id);
    app.get(&url).acting_as(&ada).await.assert_ok().assert_see("allowed");
    app.get(&url).acting_as(&bob).await.assert_ok().assert_see("denied");
    // A guest has no actor; without the middleware nobody acts either.
    app.get(&url).await.assert_ok().assert_see("denied");
    app.get(format!("/unwired/{}/can-publish", listing.id))
        .acting_as(&ada)
        .await
        .assert_ok()
        .assert_see("denied");
    // Outside a request the call has no actor.
    assert!(!lifecycle_of(&listing).can("publish").await?);
    Ok(())
}

#[laravel::test(app = app_without_auth_actor)]
async fn the_setting_turns_it_off(app: Application) -> laravel::Result<()> {
    let (ada, _, listing) = seed().await?;
    app.get(format!("/listings/{}/can-publish", listing.id))
        .acting_as(&ada)
        .await
        .assert_ok()
        .assert_see("denied");
    Ok(())
}
