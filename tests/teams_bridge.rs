//! The teams bridge (feature `teams`, the PHP `TeamsSubjectContext`): a team-scoped subject is
//! swept, retried and adopted inside its own team's context, and the caller's context comes
//! back afterwards.
#![cfg(feature = "teams")]
// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use std::sync::{LazyLock, Mutex};

use laravel::db;
use laravel::model::{create, model, update};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use lifecycle_for_rust_laravel::data::AdoptAllRequest;
use lifecycle_for_rust_laravel::{Definition, LifecycleBuilder, LifecycleSubject, Lifecycles, lifecycle, lifecycle_of};
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use teams_for_rust_laravel::data::CreateTeam;
use teams_for_rust_laravel::{ScopedToTeam, Team, TeamId, TeamsServiceProvider, context, teams};

/// A board id and the team keys in context when its `expired` hook ran (empty without one).
type Sighting = (i64, Vec<String>);

/// What the `expired` hook saw.
static SEEN: LazyLock<Mutex<Vec<Sighting>>> = LazyLock::new(Mutex::default);

/// The boards whose `expired` hook found bridge state in the hidden context (which every job
/// it dispatched would carry).
static TRAVELLING: LazyLock<Mutex<Vec<i64>>> = LazyLock::new(Mutex::default);

fn seen(board: i64) -> Option<Vec<String>> {
    SEEN.lock()
        .ok()?
        .iter()
        .find(|(id, _)| *id == board)
        .map(|(_, keys)| keys.clone())
}

struct BoardLifecycle;

impl Definition for BoardLifecycle {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle.states(["draft", "active", "expired"]).initial("draft");
        lifecycle.state("active").ttl("1 day").expires_via("expire");
        lifecycle.state("expired").on_enter_fn(|context| {
            let id = context.subject.get::<i64>("id").unwrap_or_default();
            let keys = context::keys().map_or_default(|keys| keys.iter().map(ToString::to_string).collect());
            if let Ok(mut seen) = SEEN.lock() {
                seen.push((id, keys));
            }
            let travelling = laravel::context::get_hidden::<serde_json::Value>("roundly-lifecycle.teams.previous");
            if travelling.is_some()
                && let Ok(mut boards) = TRAVELLING.lock()
            {
                boards.push(id);
            }
            Ok(())
        });
        lifecycle
            .transition("publish")
            .from(["draft"])
            .to("active")
            .allow_system();
        lifecycle
            .transition("expire")
            .from(["active"])
            .to("expired")
            .system_only();
    }
}

#[model(table = "boards", morph = "board")]
struct Board {
    id: i64,
    team_id: Option<TeamId>,
    status: Option<String>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl LifecycleSubject for Board {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("status", &BoardLifecycle);
    }
}

impl SoftDeletable for Board {}

impl ScopedToTeam for Board {
    type TeamKey = Option<TeamId>;
    const TEAM: laravel::model::Column<Self, Option<TeamId>> = Board::team_id;
}

/// SQLite gives every test its own in-memory database; PostgreSQL and MySQL keep migrated copies
/// per database name, so the schema with the teams tables gets its own name.
fn database() -> String {
    let url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    if url.starts_with("sqlite") {
        return url;
    }
    let (base, query) = url
        .split_once('?')
        .map_or((url.as_str(), None), |(base, query)| (base, Some(query)));
    query.map_or_else(|| format!("{base}_teams"), |query| format!("{base}_teams?{query}"))
}

fn create_app() -> Application {
    common::configure_with(common::provider().subject::<Board>())
        .with_envs([("DATABASE_URL", database())])
        .with_providers(|providers| {
            providers.add(TeamsServiceProvider::new().scoped::<Board>());
        })
        .create()
}

async fn board(team: Option<&Team>) -> laravel::Result<Board> {
    let board = create!(Board {
        team_id: team.map(|team| team.id.clone()),
        status: None,
    })
    .await?;
    lifecycle_of(&board).as_system().apply("publish").await?;
    Ok(board)
}

#[laravel::test(app = create_app)]
async fn a_sweep_runs_each_subject_as_its_own_team(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let api = teams().await?;
    let (acme, globex) = (
        api.create_team(CreateTeam::new("Acme")).await?,
        api.create_team(CreateTeam::new("Globex")).await?,
    );
    let (first, second) = (board(Some(&acme)).await?, board(Some(&globex)).await?);
    api.set_current(Some(&globex)).await?;
    app.travel(2 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.executed, 2, "{result:?}");
    assert_eq!(seen(first.id), Some(vec![acme.id.to_string()]));
    assert_eq!(seen(second.id), Some(vec![globex.id.to_string()]));
    // The caller's own context is back.
    assert_eq!(api.current().await?.map(|team| team.id), Some(globex.id.clone()));
    // Nothing of the bridge's sits in the hidden context, where a hook's jobs would carry it.
    let travelling = TRAVELLING.lock().map_or_default(|boards| boards.clone());
    assert!(!travelling.contains(&first.id) && !travelling.contains(&second.id));
    Ok(())
}

/// The subject's team is the sweep's own: a future of the same request running beside the
/// sweep never sees it, and fails closed rather than reading as the caller's team.
#[laravel::test(app = create_app)]
async fn a_concurrent_future_never_sees_the_subjects_team(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let api = teams().await?;
    let (acme, globex) = (
        api.create_team(CreateTeam::new("Acme")).await?,
        api.create_team(CreateTeam::new("Globex")).await?,
    );
    let swept = board(Some(&acme)).await?;
    api.set_current(Some(&globex)).await?;
    app.travel(2 * 24.hours());
    let sibling = async {
        let mut sightings = Vec::new();
        for _ in 0..200 {
            tokio::task::yield_now().await;
            sightings.push(context::keys().map(|keys| keys.iter().map(ToString::to_string).collect::<Vec<_>>()));
        }
        sightings
    };
    let (result, sightings) = tokio::join!(async { lifecycle().await?.sweep(None, None).await }, sibling);
    assert_eq!(result?.executed, 1);
    assert_eq!(seen(swept.id), Some(vec![acme.id.to_string()]));
    let acme_key = Some(vec![acme.id.to_string()]);
    assert!(
        !sightings.contains(&acme_key),
        "the sibling saw the subject's team: {sightings:?}"
    );
    assert_eq!(api.current().await?.map(|team| team.id), Some(globex.id.clone()));
    Ok(())
}

#[laravel::test(app = create_app)]
async fn a_subject_of_a_deleted_team_is_put_off(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let mut gone = teams().await?.create_team(CreateTeam::new("Gone")).await?;
    let orphan = board(Some(&gone)).await?;
    update!(gone {
        deleted_at: Some(laravel::now().timestamp())
    })
    .await?;
    app.travel(2 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.context_missing, 1, "{result:?}");
    assert_eq!(lifecycle_of(&orphan).state().await?, "active");
    assert!(teams().await?.current().await?.is_none());
    Ok(())
}

/// A board written behind the engine's back (no lifecycle record yet).
async fn raw_board(team: Option<&Team>) -> laravel::Result<i64> {
    db::table("boards")
        .insert_get_id(
            db::Values::new()
                .set(
                    "team_id",
                    team.map(|team| team.id.to_string())
                        .and_then(|key| key.parse::<i64>().ok()),
                )
                .set("status", "active"),
            "id",
        )
        .await
}

#[laravel::test(app = create_app)]
async fn adoption_skips_a_subject_without_a_team(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let acme = teams().await?.create_team(CreateTeam::new("Acme")).await?;
    let owned = raw_board(Some(&acme)).await?;
    let teamless = raw_board(None).await?;
    let report = lifecycle().await?.adopt_all(AdoptAllRequest::new("board")).await?;
    assert_eq!(report.adopted, 1, "{report:?}");
    assert_eq!(report.skipped, [ModelRef::new("board", teamless)]);
    assert!(!report.skipped.contains(&ModelRef::new("board", owned)));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn subjects_the_teams_crate_does_not_scope_run_as_they_are(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let user = create!(common::User { name: "Ada" }).await?;
    let listing = create!(common::Listing {
        user_id: Some(user.id),
        status: None
    })
    .await?;
    lifecycle_of(&listing).by(&user).apply("publish").await?;
    app.travel(40 * 24.hours());
    let result = lifecycle().await?.sweep(None, None).await?;
    assert_eq!(result.executed, 1, "{result:?}");
    Ok(())
}
