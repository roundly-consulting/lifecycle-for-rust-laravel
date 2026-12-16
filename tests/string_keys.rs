//! Subjects and actors keyed by UUID or ULID (`LIFECYCLE_KEY_TYPE` / `LIFECYCLE_ACTOR_KEY_TYPE`,
//! the `uuid-keys` / `ulid-keys` and `uuid-actor-keys` / `ulid-actor-keys` builds):
//! `cargo test --features sqlite,uuid-keys,uuid-actor-keys --test string_keys`.

#![cfg(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
))]

use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use lifecycle_for_rust_laravel::SoftDeletable;
use lifecycle_for_rust_laravel::data::SweepOptions;
use lifecycle_for_rust_laravel::models::{LifecycleSchedule, LifecycleState, LifecycleTransition};
use lifecycle_for_rust_laravel::{
    ActorKey, Definition, LifecycleBuilder, LifecycleError, LifecycleHandle, LifecycleServiceProvider,
    LifecycleSubject, Lifecycles, ModelRef, RefKey, SubjectKey, actor_key_type, lifecycle, lifecycle_of,
    subject_key_type,
};

laravel::db::migrations!(fn string_migrations = "tests/string_migrations");

/// A subject keyed by this build's [`SubjectKey`].
#[model(morph = "gadget")]
pub struct Gadget {
    /// The key.
    pub id: SubjectKey,
    /// The title.
    #[default]
    pub title: String,
    /// The lifecycle column.
    pub status: Option<String>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it last changed.
    pub updated_at: Option<Timestamp>,
}

/// An actor keyed by this build's [`ActorKey`].
#[model(table = "people", morph = "person")]
pub struct Person {
    /// The key.
    pub id: ActorKey,
    /// The name.
    #[default]
    pub name: String,
}

struct GadgetLifecycle;

impl Definition for GadgetLifecycle {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle
            .states(["draft", "active", "closed"])
            .initial("draft")
            .terminal(["closed"]);
        lifecycle.state("active").quota(1, ["title"]);
        lifecycle
            .transition("publish")
            .from(["draft"])
            .to("active")
            .reversible()
            .allow_system();
        lifecycle
            .transition("close")
            .from(["active"])
            .to("closed")
            .allow_system();
    }
}

impl SoftDeletable for Gadget {}

impl LifecycleSubject for Gadget {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("status", &GadgetLifecycle);
    }
}

/// The database URL for this build's schema: PostgreSQL and MySQL keep migrated copies per
/// database name, so a string-keyed schema needs a name of its own.
fn database() -> String {
    let url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    if url.starts_with("sqlite") {
        return url;
    }
    let (base, query) = url
        .split_once('?')
        .map_or((url.as_str(), None), |(base, query)| (base, Some(query)));
    let named = format!("{base}_lk_{}_{}", subject_key_type(), actor_key_type());
    query.map_or(named.clone(), |query| format!("{named}?{query}"))
}

fn configure(key_type: &str, actor_key_type: &str) -> laravel::foundation::ApplicationBuilder {
    testing_for_rust_laravel::app::configure(
        env!("CARGO_MANIFEST_DIR"),
        LifecycleServiceProvider::new().subject::<Gadget>(),
    )
    .with_envs([
        (
            "DB_CONNECTION",
            std::env::var("DB_CONNECTION").unwrap_or_else(|_| "sqlite".to_owned()),
        ),
        ("DATABASE_URL", database()),
        ("LIFECYCLE_KEY_TYPE", key_type.to_owned()),
        ("LIFECYCLE_ACTOR_KEY_TYPE", actor_key_type.to_owned()),
    ])
    .with_migrations(string_migrations())
    .refresh_database()
}

fn keyed() -> Application {
    configure(subject_key_type(), actor_key_type()).create()
}

#[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
async fn gadget(title: &str) -> laravel::Result<Gadget> {
    create!(Gadget { title: title, .. }).await
}

#[cfg(feature = "uuid-keys")]
async fn gadget(title: &str) -> laravel::Result<Gadget> {
    create!(Gadget {
        id: laravel::str::uuid7(),
        title: title,
        ..
    })
    .await
}

#[cfg(feature = "ulid-keys")]
async fn gadget(title: &str) -> laravel::Result<Gadget> {
    create!(Gadget {
        id: SubjectKey::from(laravel::str::ulid()),
        title: title,
        ..
    })
    .await
}

#[cfg(not(any(feature = "ulid-actor-keys", feature = "uuid-actor-keys")))]
async fn person(name: &str) -> laravel::Result<Person> {
    create!(Person { name: name }).await
}

#[cfg(feature = "uuid-actor-keys")]
async fn person(name: &str) -> laravel::Result<Person> {
    create!(Person {
        id: laravel::str::uuid7(),
        name: name
    })
    .await
}

#[cfg(feature = "ulid-actor-keys")]
async fn person(name: &str) -> laravel::Result<Person> {
    create!(Person {
        id: ActorKey::from(laravel::str::ulid()),
        name: name
    })
    .await
}

#[laravel::test(app = keyed)]
async fn string_keyed_subjects_and_actors_move_through_their_lifecycle(app: Application) -> laravel::Result<()> {
    let gadget = gadget("lamp").await?;
    let ada = person("ada").await?;
    let actor = ModelRef::of(&ada);
    let handle = lifecycle_of(&gadget).by(&ada);
    let subject = handle.subject();
    if subject_key_type() != "bigint" {
        assert!(matches!(subject.id, RefKey::String(_)), "{subject:?}");
    }
    assert_eq!(handle.state().await?, "draft");
    handle.apply("publish").await?;
    assert_eq!(handle.state().await?, "active");

    let last = handle.last_transition().await?.ok_or_else(|| laravel::abort(500))?;
    assert_eq!(last.actor, Some(actor.clone()));
    let stored = LifecycleTransition::query()
        .filter(LifecycleTransition::id.eq(last.id))
        .first()
        .await?
        .ok_or_else(|| laravel::abort(500))?;
    assert_eq!(stored.subject_id, gadget.id);
    assert_eq!(stored.actor_id, Some(ada.id));

    assert!(handle.freeze(None).await?);
    let state = LifecycleState::query()
        .filter(LifecycleState::subject_id.eq(gadget.id))
        .first()
        .await?
        .ok_or_else(|| laravel::abort(500))?;
    assert_eq!(state.frozen_by_id, Some(ada.id));
    assert!(handle.unfreeze().await?);

    let at = Timestamp::now() + 2.hours();
    let scheduled = handle.schedule("close", at).await?;
    assert_eq!(scheduled.subject, subject);
    let row = LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.eq(scheduled.id))
        .first()
        .await?
        .ok_or_else(|| laravel::abort(500))?;
    assert_eq!((row.subject_id, row.scheduled_by_id), (gadget.id, Some(ada.id)));
    app.travel(3.hours());
    let options = SweepOptions {
        skip_warnings: true,
        ..SweepOptions::default()
    };
    assert_eq!(lifecycle().await?.run_due_schedules(options).await?.executed, 1);
    assert_eq!(handle.state().await?, "closed");

    app.command(&format!("lifecycle:show gadget {}", subject.id))
        .await
        .assert_successful()
        .assert_output_contains("closed");
    Ok(())
}

#[laravel::test(app = keyed)]
async fn a_key_of_another_type_is_refused_not_a_panic(app: Application) -> laravel::Result<()> {
    let wrong_subject = if subject_key_type() == "bigint" {
        ModelRef::new("gadget", "0193b6a2-6f1e-7c3a-9d2b-4c5e6f708192")
    } else {
        ModelRef::new("gadget", 5)
    };
    let error = LifecycleHandle::new(wrong_subject.clone()).state().await;
    assert!(matches!(error, Err(LifecycleError::InvalidUsage(_))), "{error:?}");
    app.command(&format!("lifecycle:show gadget {}", wrong_subject.id))
        .await
        .assert_exit_code(1);

    let gadget = gadget("lamp").await?;
    let wrong_actor = if actor_key_type() == "bigint" {
        ModelRef::new("person", "05")
    } else {
        ModelRef::new("person", 5)
    };
    let error = lifecycle_of(&gadget).by_ref(wrong_actor).apply("publish").await;
    assert!(matches!(error, Err(LifecycleError::InvalidUsage(_))), "{error:?}");
    assert_eq!(lifecycle_of(&gadget).state().await?, "draft", "nothing was written");
    Ok(())
}

#[cfg(any(feature = "ulid-keys", feature = "ulid-actor-keys"))]
#[laravel::test(app = keyed)]
async fn a_lower_case_ulid_names_the_same_model(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let gadget = gadget("lamp").await?;
    let ada = person("ada").await?;
    let lower = |reference: ModelRef| {
        let id = reference.id.to_string().to_ascii_lowercase();
        ModelRef::new(reference.kind, id)
    };
    let subject = if subject_key_type() == "ulid" {
        lower(ModelRef::of(&gadget))
    } else {
        ModelRef::of(&gadget)
    };
    let actor = if actor_key_type() == "ulid" {
        lower(ModelRef::of(&ada))
    } else {
        ModelRef::of(&ada)
    };
    let applied = LifecycleHandle::new(subject).by_ref(actor).apply("publish").await?;
    let _ = applied;
    let last = lifecycle_of(&gadget)
        .last_transition()
        .await?
        .ok_or_else(|| laravel::abort(500))?;
    assert_eq!(last.actor, Some(ModelRef::of(&ada)), "stored in the canonical spelling");
    Ok(())
}

// PHP's `HasUlids` writes ULIDs lower case: every key column of the package's tables holds that
// spelling, so both twins' rows match on PostgreSQL and SQLite.
#[cfg(any(feature = "ulid-keys", feature = "ulid-actor-keys"))]
#[laravel::test(app = keyed)]
async fn ulid_keys_are_stored_lower_case(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let gadget = gadget("desk").await?;
    let ada = person("ada").await?;
    lifecycle_of(&gadget).by(&ada).apply("publish").await?;
    let stored = |table: &'static str, column: &'static str| async move {
        laravel::db::table(table).select([column]).pluck::<String>(column).await
    };
    if subject_key_type() == "ulid" {
        let key = gadget.id.to_string();
        assert_eq!(key, key.to_ascii_lowercase(), "the model's key prints lower case");
        assert_eq!(stored("gadgets", "id").await?, vec![key.clone()]);
        assert_eq!(stored("lifecycle_states", "subject_id").await?, vec![key.clone()]);
        assert!(
            stored("lifecycle_transitions", "subject_id")
                .await?
                .iter()
                .all(|id| *id == key)
        );
    }
    if actor_key_type() == "ulid" {
        let key = ada.id.to_string();
        assert_eq!(key, key.to_ascii_lowercase(), "the actor's key prints lower case");
        let actors = laravel::db::table("lifecycle_transitions")
            .filter(laravel::db::col("actor_id").is_not_null())
            .pluck::<String>("actor_id")
            .await?;
        assert_eq!(actors, vec![key]);
    }
    Ok(())
}

#[laravel::test]
async fn a_key_type_other_than_the_build_stores_stops_the_boot() {
    let other = |built: &str| if built == "uuid" { "ulid" } else { "uuid" };
    for (subjects, actors, key) in [
        (other(subject_key_type()), actor_key_type(), "LIFECYCLE_KEY_TYPE"),
        (subject_key_type(), other(actor_key_type()), "LIFECYCLE_ACTOR_KEY_TYPE"),
    ] {
        let error = configure(subjects, actors)
            .create()
            .boot()
            .await
            .err()
            .map_or_default(|error| error.to_string());
        assert!(error.contains(key), "{error}");
    }
}

// ULID keys bind lower case, as PHP's `HasUlids` stores them, so the keyset cursor walks a table
// of lower-case keys page by page (with upper-case binds it never moved past the first page).
#[cfg(feature = "ulid-keys")]
#[laravel::test(app = keyed)]
async fn adopting_lower_case_ulids_walks_every_row(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let rows: Vec<_> = (0..5)
        .map(|_| laravel::db::values! { id: laravel::str::ulid().to_string().to_ascii_lowercase(), title: "lamp" })
        .collect();
    laravel::db::table("gadgets").insert(rows).await?;
    let walked = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        lifecycle()
            .await?
            .adopt_all(lifecycle_for_rust_laravel::data::AdoptAllRequest::new("gadget").chunk(2))
            .await
    })
    .await;
    let Ok(walked) = walked else {
        panic!("it repeated a page forever");
    };
    assert_eq!(walked?.adopted, 5);
    app.assert_database_count("lifecycle_states", 5).await;
    Ok(())
}

#[laravel::test(app = keyed)]
async fn a_quota_counts_string_keyed_subjects(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let first = gadget("quota").await?;
    let second = gadget("quota").await?;
    lifecycle_of(&first).as_system().apply("publish").await?;
    let error = lifecycle_of(&second).as_system().apply("publish").await;
    let denied = match &error {
        Err(error) => error.decision().is_some_and(|decision| decision.has("quota_exceeded")),
        Ok(_) => false,
    };
    assert!(denied, "{error:?}");
    Ok(())
}
