//! The `lifecycle:*` console commands.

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
use laravel::model::create;
use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::lifecycle_of;

async fn published() -> laravel::Result<Listing> {
    let user = create!(User { name: "Ada" }).await?;
    let listing = create!(Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    Ok(listing)
}

#[laravel::test(app = common::create)]
async fn sweep_runs_due_schedules(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let listing = published().await?;
    app.travel(40 * 24.hours());
    app.command("lifecycle:sweep --limit=10")
        .await
        .assert_successful()
        .assert_output_contains("executed");
    assert_eq!(lifecycle_of(&listing).state().await?, "expired");
    app.command("lifecycle:sweep --queue --no-warnings")
        .await
        .assert_successful();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn prune_reports_or_deletes(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    published().await?;
    app.command("lifecycle:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Deleted 0 history row(s)");
    app.travel(40 * 24.hours());
    app.command("lifecycle:prune --history-days=30 --dry-run")
        .await
        .assert_successful();
    app.assert_database_count("lifecycle_transitions", 2).await;
    app.command("lifecycle:prune --history-days=30 --schedule-days=30")
        .await
        .assert_successful();
    app.assert_database_count("lifecycle_transitions", 0).await;
    app.command("lifecycle:prune --history-days=0")
        .await
        .assert_exit_code(1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn adopt_adopts_every_row(app: Application) -> laravel::Result<()> {
    laravel::db::table("listings")
        .insert(laravel::db::Values::new().set("status", "closed").set("title", "raw"))
        .await?;
    app.command("lifecycle:adopt listing --chunk=10 --no-expiry")
        .await
        .assert_successful()
        .assert_error_output_contains("Adopted 1 subject(s).");
    app.command("lifecycle:adopt ghost").await.assert_exit_code(1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn show_describes_a_subject(app: Application) -> laravel::Result<()> {
    let listing = published().await?;
    app.command(&format!("lifecycle:show listing {} --history=5", listing.id))
        .await
        .assert_successful()
        .assert_output_contains("Active (active)")
        .assert_output_contains("publish");
    app.command("lifecycle:show listing 999999").await.assert_exit_code(1);
    app.command(&format!("lifecycle:show listing {} --lifecycle=nope", listing.id))
        .await
        .assert_exit_code(1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn validate_reports_every_definition(app: Application) {
    app.command("lifecycle:validate")
        .await
        .assert_successful()
        .assert_output_contains("listing:status");
    app.command("lifecycle:validate ticket:priority --strict")
        .await
        .assert_successful();
    app.command("lifecycle:validate ghost").await.assert_exit_code(1);
}

#[laravel::test(app = common::create)]
async fn graph_prints_or_writes(app: Application) -> laravel::Result<()> {
    app.command("lifecycle:graph listing")
        .await
        .assert_successful()
        .assert_output_contains("stateDiagram-v2");
    app.command("lifecycle:graph listing:status --format=dot")
        .await
        .assert_successful()
        .assert_output_contains("digraph");
    app.command("lifecycle:graph listing --format=svg")
        .await
        .assert_exit_code(1);
    let dir = std::env::temp_dir().join(format!("lifecycle-graph-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("graph.mmd");
    app.command_args([
        "lifecycle:graph",
        "listing",
        "--output",
        path.to_str().unwrap_or_default(),
    ])
    .await
    .assert_successful();
    assert!(std::fs::read_to_string(&path)?.contains("stateDiagram-v2"));
    std::fs::remove_dir_all(&dir)?;
    app.command("lifecycle:graph listing --output=/nonexistent/dir/graph.mmd")
        .await
        .assert_exit_code(1);
    Ok(())
}

fn without_retention() -> Application {
    common::configure()
        .with_env("LIFECYCLE_SCHEDULES_PRUNE_AFTER_DAYS", "never")
        .create()
}

#[laravel::test(app = without_retention)]
async fn prune_without_retention_does_nothing(app: Application) {
    app.command("lifecycle:prune")
        .await
        .assert_successful()
        .assert_error_output_contains("Nothing to prune");
}
