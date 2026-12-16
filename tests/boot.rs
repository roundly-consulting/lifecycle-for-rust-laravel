//! Boot checks: invalid settings and invalid definitions stop the application.

// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use laravel::model::model;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::SoftDeletable;
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleServiceProvider, LifecycleSubject, Lifecycles,
};

struct Broken;

impl Definition for Broken {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle.states(["a", "b"]).initial("missing");
        lifecycle.transition("go").from(["a"]).to("nowhere");
    }
}

#[model(table = "tickets", morph = "broken_ticket")]
struct BrokenTicket {
    id: i64,
    priority: Option<i64>,
    stage: Option<String>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl SoftDeletable for BrokenTicket {}

impl LifecycleSubject for BrokenTicket {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("stage", &Broken);
    }
}

#[laravel::test]
async fn the_test_application_boots() {
    common::configure()
        .create()
        .boot()
        .await
        .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn an_invalid_setting_stops_the_boot() {
    for (key, value) in [
        ("LIFECYCLE_ROLLBACK_MAX_STEPS", "0"),
        ("LIFECYCLE_HISTORY_PRUNE_AFTER_DAYS", "-3"),
        ("LIFECYCLE_ROLLBACK_DEFAULT_WINDOW", "soon"),
    ] {
        // An invalid environment panics while the application is built.
        let built = std::panic::catch_unwind(|| common::configure().with_env(key, value).create());
        assert!(built.is_err(), "{key}={value} built");
    }
}

#[laravel::test]
async fn an_invalid_definition_stops_the_boot() {
    let error = common::configure_with(LifecycleServiceProvider::new().subject::<BrokenTicket>())
        .create()
        .boot()
        .await
        .err()
        .map_or_default(|error| error.to_string());
    assert!(error.contains("missing"), "{error}");
}
