//! The definition validator: every issue it reports, and their messages.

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

use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::definition::CompiledDefinition;
use lifecycle_for_rust_laravel::{LifecycleBuilder, LifecycleError};
use package_toolkit_for_rust_laravel::locale;

/// Every issue code of the definition `define` builds.
fn issues(define: impl FnOnce(&mut LifecycleBuilder)) -> Vec<&'static str> {
    let mut builder = LifecycleBuilder::default();
    define(&mut builder);
    let report = match CompiledDefinition::compile("Test", &builder) {
        Ok(compiled) => compiled.report,
        Err(LifecycleError::InvalidDefinition { report, .. }) => *report,
        Err(error) => panic!("{error}"),
    };
    for issue in &report.issues {
        assert_ne!(issue.message(), "");
    }
    report.issues.iter().map(|issue| issue.code.as_str()).collect()
}

fn base(lifecycle: &mut LifecycleBuilder) {
    lifecycle.states(["a", "b", "c"]).initial("a").terminal(["c"]);
    lifecycle.transition("go").from(["a"]).to("b");
    lifecycle.transition("end").from(["b"]).to("c");
}

#[track_caller]
fn assert_has(codes: &[&str], code: &str) {
    assert!(codes.contains(&code), "expected {code} in {codes:?}");
}

#[laravel::test(app = common::create)]
async fn a_valid_definition_has_no_issues(app: Application) {
    let _ = &app;
    assert_eq!(issues(base), Vec::<&str>::new());
}

#[laravel::test(app = common::create)]
async fn structural_errors_are_reported(app: Application) {
    let _ = &app;
    assert_has(&issues(|_| {}), "no_states");
    assert_has(
        &issues(|l| {
            l.states(["a", "a"]).initial("a");
        }),
        "duplicate_state",
    );
    assert_has(
        &issues(|l| {
            l.states(["x".repeat(65)]).initial("a");
        }),
        "invalid_state_value",
    );
    assert_has(
        &issues(|l| {
            l.states(["a"]);
        }),
        "missing_initial",
    );
    assert_has(
        &issues(|l| {
            l.states(["a"]).initial("z");
        }),
        "unknown_state",
    );
    assert_has(
        &issues(|l| {
            l.states(["a"]).initial("a").terminal(["a"]);
        }),
        "initial_is_terminal",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("Bad Name").from(["a"]).to("b");
        }),
        "invalid_transition_name",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("@expiry").from(["a"]).to("b");
        }),
        "reserved_transition_name",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("go").from(["a"]).to("b");
        }),
        "duplicate_transition",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").to("b");
        }),
        "transition_without_source",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").from(["a"]);
        }),
        "transition_without_target",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").from(["c"]).to("a");
        }),
        "terminal_has_outgoing",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").from(["b"]).to("b");
        }),
        "self_transition_not_allowed",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").from(["q"]).to("b");
        }),
        "unknown_state",
    );
}

#[laravel::test(app = common::create)]
async fn expiry_errors_are_reported(app: Application) {
    let _ = &app;
    assert_has(
        &issues(|l| {
            base(l);
            l.state("c").ttl("1 day");
        }),
        "ttl_on_terminal",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").ttl("1 day");
        }),
        "ttl_without_expiry_transition",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").ttl("1 day").expires_via("nope");
        }),
        "expiry_transition_invalid",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").ttl("1 day").expires_via("end");
        }),
        "expiry_transition_not_system",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").grace("1 day");
        }),
        "grace_without_ttl",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").warn_before(["1 day"]);
        }),
        "warn_without_ttl",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").ttl("soon");
        }),
        "invalid_duration",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("lapse").from(["b"]).to("c").system_only();
            l.state("b")
                .ttl("1 day")
                .expires_via("lapse")
                .warn_before(["1 hour", "60 minutes"]);
        }),
        "invalid_warning_leads",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("lapse").from(["b"]).to("c").system_only();
            l.state("b").ttl("2 days").expires_via("lapse").sealed_after("1 day");
        }),
        "expiry_blocked_by_seal",
    );
}

#[laravel::test(app = common::create)]
async fn rule_errors_are_reported(app: Application) {
    let _ = &app;
    assert_has(
        &issues(|l| {
            base(l);
            l.state("a").quota(1, ["owner_id"]);
        }),
        "quota_on_initial_state",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").quota(-1, ["owner_id"]);
        }),
        "invalid_quota",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").quota_named(1, ["x"], "q").quota_named(2, ["y"], "q");
        }),
        "duplicate_quota_name",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("b").quota(1, ["bad column"]);
        }),
        "invalid_identifier",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("go").from(["a"]).to("b").rate_limit(
                0,
                "1 minute",
                lifecycle_for_rust_laravel::enums::RateLimitScope::default(),
            );
        }),
        "invalid_rate_limit",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").from(["a"]).to("b").max_occurrences(0);
        }),
        "invalid_max_occurrences",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").from(["a"]).to("b").system_only().requires_actor();
        }),
        "conflicting_actor_rules",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x").from(["a"]).to("b").not_before("bad column", None);
        }),
        "invalid_identifier",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x")
                .from(["a"])
                .to("b")
                .not_after("opens_at", Some("later"));
        }),
        "invalid_duration",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("x")
                .from(["a"])
                .to("b")
                .handled_by_fn(|_| Ok(()))
                .reversible();
        }),
        "irreversible_by_handler",
    );
}

#[laravel::test(app = common::create)]
async fn warnings_are_reported(app: Application) {
    let _ = &app;
    assert_has(
        &issues(|l| {
            base(l);
            l.states(["a", "b", "c", "lonely"]);
        }),
        "unreachable_state",
    );
    assert_has(
        &issues(|l| {
            l.states(["a", "b"]).initial("a");
            l.transition("go").from(["a"]).to("b");
        }),
        "dead_end_state",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.transition("go2").from(["a"]).to("b");
        }),
        "ambiguous_target",
    );
    assert_has(
        &issues(|l| {
            base(l);
            l.state("c").sealed_after("1 day");
        }),
        "sealed_terminal",
    );
}

#[laravel::test(app = common::create)]
async fn messages_are_translated(app: Application) {
    let _ = &app;
    let mut builder = LifecycleBuilder::default();
    builder.states(["a"]);
    let Err(LifecycleError::InvalidDefinition { report, .. }) = CompiledDefinition::compile("Test", &builder) else {
        panic!("expected an invalid definition");
    };
    let english = report.issues[0].message();
    locale::set("sk");
    assert_ne!(report.issues[0].message(), english);
}
