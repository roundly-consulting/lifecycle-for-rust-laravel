//! The query scopes and validation rules on a subject type (the PHP trait's scopes, `ValidState`
//! and `ValidTransition`).

// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use common::{Listing, ListingLifecycle, User};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use lifecycle_for_rust_laravel::{LifecycleError, ValidState, ValidTransition, lifecycle_of, lifecycle_scopes};
use serde_json::{Map, Value, json};

async fn listing(user: &User) -> laravel::Result<Listing> {
    create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await
}

async fn ids(condition: laravel::db::Condition) -> laravel::Result<Vec<i64>> {
    let mut ids: Vec<i64> = Listing::query()
        .filter(condition)
        .get()
        .await?
        .iter()
        .map(|listing| listing.id)
        .collect();
    ids.sort_unstable();
    Ok(ids)
}

#[laravel::test(app = common::create)]
async fn scopes_filter_subjects_by_their_lifecycle(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let user = create!(User { name: "Ada" }).await?;
    let live = listing(&user).await?;
    let draft = listing(&user).await?;
    let frozen = listing(&user).await?;
    lifecycle_of(&live).by(&user).apply("publish").await?;
    lifecycle_of(&frozen).by(&user).apply("publish").await?;
    lifecycle_of(&frozen).freeze(None).await?;
    let scopes = lifecycle_scopes::<Listing>();

    assert_eq!(ids(scopes.where_state(["active"]).await?).await?, [live.id, frozen.id]);
    assert_eq!(
        ids(scopes.clone().on("status").where_not_state(["active"]).await?).await?,
        [draft.id]
    );
    assert_eq!(ids(scopes.where_frozen().await?).await?, [frozen.id]);
    assert_eq!(ids(scopes.where_in_state_for("1 day").await?).await?, [] as [i64; 0]);
    let expiring = ids(scopes.where_expiring_within("31 days").await?).await?;
    assert!(
        expiring.contains(&live.id) && !expiring.contains(&draft.id),
        "{expiring:?}"
    );
    assert_eq!(ids(scopes.where_expired().await?).await?, [] as [i64; 0]);

    app.travel(31 * 24.hours());
    assert_eq!(
        ids(scopes.where_in_state_for("1 day").await?).await?,
        [live.id, draft.id, frozen.id]
    );
    let expired = ids(scopes.where_expired().await?).await?;
    assert!(
        expired.contains(&live.id) && !expired.contains(&draft.id),
        "{expired:?}"
    );
    let grace = ids(scopes.where_in_grace().await?).await?;
    assert!(grace.contains(&live.id), "{grace:?}");
    let fresh = ids(scopes.where_not_expired().await?).await?;
    assert!(fresh.contains(&draft.id) && !fresh.contains(&live.id), "{fresh:?}");
    assert_eq!(ids(scopes.where_expiring_within("1 day").await?).await?, [] as [i64; 0]);

    app.travel(5 * 24.hours());
    assert!(!ids(scopes.where_in_grace().await?).await?.contains(&live.id));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn scopes_refuse_undeclared_states_and_lifecycles(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let scopes = lifecycle_scopes::<Listing>();
    let error = scopes.where_state(["nope"]).await.unwrap_err();
    assert!(matches!(error, LifecycleError::UnknownState { .. }), "{error:?}");
    let error = scopes.clone().on("ghost").where_frozen().await.unwrap_err();
    assert!(matches!(error, LifecycleError::UnknownLifecycle(_)), "{error:?}");
    let error = scopes.where_in_state_for("soon").await.unwrap_err();
    assert!(matches!(error, LifecycleError::InvalidUsage(_)), "{error:?}");
    Ok(())
}

async fn errors(rule: Rule, value: Value) -> laravel::Result<Vec<String>> {
    let mut input = Map::new();
    input.insert("status".to_owned(), value);
    match Rules::new().field("status", [rule]).validate(&input).await {
        Ok(()) => Ok(Vec::new()),
        Err(ValidationError::Invalid(errors)) => Ok(errors.errors().get("status").cloned().unwrap_or_default()),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

#[laravel::test(app = common::create)]
async fn valid_state_accepts_declared_states_only(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let invalid = ["The status is not a valid state.".to_owned()];
    assert_eq!(
        errors(Rule::custom(ValidState::of::<Listing>()), json!("active")).await?,
        [] as [String; 0]
    );
    assert_eq!(
        errors(Rule::custom(ValidState::of::<Listing>()), json!("nope")).await?,
        invalid
    );
    assert_eq!(
        errors(Rule::custom(ValidState::of::<Listing>()), json!(["active"])).await?,
        invalid
    );
    let of_definition = ValidState::of_definition(&ListingLifecycle)?;
    assert_eq!(
        errors(Rule::custom(of_definition.clone()), json!("closed")).await?,
        [] as [String; 0]
    );
    assert_eq!(errors(Rule::custom(of_definition), json!("nope")).await?, invalid);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn valid_transition_runs_the_guard_pipeline(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let stranger = create!(User { name: "Bob" }).await?;
    let item = listing(&user).await?;
    let rule = ValidTransition::of(&item).by(&user);
    assert_eq!(
        errors(Rule::custom(rule.clone()), json!("publish")).await?,
        [] as [String; 0]
    );
    let refused = lifecycle_of(&item).by(&user).check("close").await?;
    let expected: Vec<String> = refused.denials.iter().map(|denial| denial.message.clone()).collect();
    assert_eq!(
        errors(Rule::custom(rule.clone()), json!("close")).await?,
        [expected.join(" ")]
    );
    let invalid = ["The status is not a transition that can be applied.".to_owned()];
    assert_eq!(errors(Rule::custom(rule.clone()), json!(7)).await?, invalid);
    assert_eq!(
        errors(Rule::custom(ValidTransition::of(&item).on("ghost")), json!("publish")).await?,
        invalid
    );
    let denied = errors(Rule::custom(ValidTransition::of(&item).by(&stranger)), json!("publish")).await?;
    assert_eq!(denied.len(), 1);
    assert_ne!(denied, invalid);

    let to_state = ValidTransition::of(&item).by(&user).to_state();
    assert_eq!(
        errors(Rule::custom(to_state.clone()), json!("active")).await?,
        [] as [String; 0]
    );
    assert_eq!(errors(Rule::custom(to_state), json!(["active"])).await?, invalid);
    Ok(())
}
