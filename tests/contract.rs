//! The PHP twin's contract fixtures: schema, graphs and wire shapes, byte for byte.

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
use lifecycle_for_rust_laravel::data::Payload;
use lifecycle_for_rust_laravel::definition::{CompiledDefinition, render_graph};
use lifecycle_for_rust_laravel::enums::GraphFormat;
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleResource, TransitionRecordResource, lifecycle_of,
};
use serde_json::{Value, json};

fn compiled() -> CompiledDefinition {
    let mut builder = LifecycleBuilder::default();
    ListingLifecycle.define(&mut builder);
    CompiledDefinition::compile(&ListingLifecycle.name(), &builder).unwrap_or_else(|error| panic!("{error}"))
}

#[laravel::test(app = common::create)]
async fn the_schema_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    // The golden is the PHP twin's SQLite schema; the PostgreSQL leg checks behaviour only.
    if laravel::db::default_connection()?.driver() != laravel::db::Driver::Sqlite {
        return Ok(());
    }
    testing_for_rust_laravel::schema::assert_matches_golden(
        common::DIR,
        "contract/schema.sqlite.json",
        &[
            "lifecycle_quota_locks",
            "lifecycle_schedules",
            "lifecycle_states",
            "lifecycle_transitions",
        ],
    )
    .await
}

#[test]
fn the_graphs_match_the_php_twin() {
    let definition = compiled();
    testing_for_rust_laravel::goldens::assert_bytes_match(
        common::DIR,
        "contract/graph.mermaid",
        render_graph(&definition, GraphFormat::Mermaid).as_bytes(),
    );
    testing_for_rust_laravel::goldens::assert_bytes_match(
        common::DIR,
        "contract/graph.dot",
        render_graph(&definition, GraphFormat::Dot).as_bytes(),
    );
}

/// Ids are relative to the first history row and the user (other legs keep counting).
fn normalise(value: &mut Value, user: i64, first: i64) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Number(id)) = map.get("id").cloned()
                && let Some(id) = id.as_i64()
            {
                let relative = if map.contains_key("kind") {
                    id - first + 1
                } else {
                    id - user + 1
                };
                map.insert("id".to_owned(), json!(relative));
            }
            for (key, child) in map.iter_mut() {
                if key != "id" {
                    normalise(child, user, first);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| normalise(item, user, first)),
        _ => {}
    }
}

#[laravel::test(app = common::create)]
async fn the_wire_shapes_match_the_php_twin(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    let first = lifecycle_of(&listing)
        .history(10)
        .await?
        .last()
        .map_or(0, |record| record.id);

    lifecycle_of(&listing).by(&user).apply("publish").await?;
    let active = serde_json::to_value(LifecycleResource::new(&lifecycle_of(&listing).by(&user)).await?)?;

    lifecycle_of(&listing).by(&user).apply("close").await?;
    lifecycle_of(&listing)
        .by(&user)
        .because("Back on sale")
        .apply("reopen")
        .await?;
    let mut note = Payload::new();
    note.insert("note".to_owned(), json!("Sold"));
    lifecycle_of(&listing).by(&user).with(note).apply("close").await?;

    let decision = lifecycle_of(&listing).by(&user).check("reopen").await?.to_json();
    let retryable = lifecycle_of(&listing)
        .by(&user)
        .because("Again")
        .check("reopen")
        .await?
        .to_json();
    let record = lifecycle_of(&listing)
        .last_transition()
        .await?
        .unwrap_or_else(|| panic!("no history"));
    let definition = compiled();
    let plain = TransitionRecordResource::new(&record, &definition).await?;
    let with_context = plain.clone().with_context(&record);

    let mut actual = json!({
        "lifecycle": active,
        "decision": decision,
        "retryable_decision": retryable,
        "transition_record": serde_json::to_value(plain)?,
        "transition_record_with_context": serde_json::to_value(with_context)?,
    });
    normalise(&mut actual, user.id, first);
    testing_for_rust_laravel::json::assert_no_class_names(&actual);
    testing_for_rust_laravel::goldens::assert_json_matches(common::DIR, "contract/wire.json", &actual);
    Ok(())
}

#[laravel::test(app = common::bouncers)]
async fn the_rate_limit_window_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    let golden: Value = serde_json::from_str(include_str!("goldens/contract/rate_limit.json"))?;
    let start = common::contract_now() + 2.hours();
    app.travel_to(start);
    let bouncer = create!(common::Bouncer { state: None }).await?;
    let handle = lifecycle_of(&bouncer);
    let mut steps = Vec::new();
    for step in golden.as_array().into_iter().flatten() {
        let offset = step["offset"].as_i64().unwrap_or_default();
        let action = step["action"].as_str().unwrap_or_default();
        app.travel_to(start + offset.seconds());
        let decision = if action == "apply" {
            handle.attempt("go").await?.decision
        } else {
            handle.check("go").await?
        };
        if action == "apply" && decision.allowed {
            handle.apply("back").await?;
        }
        steps.push(json!({
            "offset": offset,
            "action": action,
            "allowed": decision.allowed,
            "codes": decision.codes(),
            "retry_after": decision.retry_after.map(lifecycle_for_rust_laravel::time::stored),
        }));
    }
    testing_for_rust_laravel::goldens::assert_json_matches(
        common::DIR,
        "contract/rate_limit.json",
        &Value::Array(steps),
    );
    Ok(())
}
