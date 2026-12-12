//! Responses: no class names over the wire, and a swappable actor renderer.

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
use lifecycle_for_rust_laravel::definition::CompiledDefinition;
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleResource, TransitionRecordResource, lifecycle_of,
};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RenderReference};
use serde_json::{Value, json};

struct Cards;

#[async_trait]
impl RenderReference for Cards {
    async fn render(&self, role: &str, references: &[ModelRef]) -> laravel::Result<Vec<Value>> {
        Ok(references
            .iter()
            .map(|reference| json!({ "id": reference.id, "role": role, "name": "Ada" }))
            .collect())
    }
}

fn compiled() -> CompiledDefinition {
    let mut builder = LifecycleBuilder::default();
    common::ListingLifecycle.define(&mut builder);
    CompiledDefinition::compile(&common::ListingLifecycle.name(), &builder).unwrap_or_else(|error| panic!("{error}"))
}

#[laravel::test(app = common::create)]
async fn resources_carry_no_class_names(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    let resource = serde_json::to_value(LifecycleResource::new(&lifecycle_of(&listing).by(&user)).await?)?;
    testing_for_rust_laravel::json::assert_no_class_names(&resource);
    assert_eq!(
        resource["last_transition"]["actor"],
        json!({ "id": user.id, "type": "User" })
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_actor_renderer_can_be_swapped(app: Application) -> laravel::Result<()> {
    app.swap_as(Arc::new(Cards) as Arc<dyn RenderReference>);
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let result = lifecycle_of(&listing).by(&user).because("Go").apply("publish").await?;
    let resource = serde_json::to_value(TransitionRecordResource::new(&result.record, &compiled()).await?)?;
    assert_eq!(
        resource["actor"],
        json!({ "id": user.id, "role": "lifecycle.actor", "name": "Ada" })
    );
    let system = lifecycle_of(&listing).apply("archive").await?;
    let resource = serde_json::to_value(TransitionRecordResource::new(&system.record, &compiled()).await?)?;
    assert_eq!(resource["actor"], Value::Null);
    Ok(())
}
