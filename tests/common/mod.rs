//! Host fixtures: `User`, the README's `Listing` (soft deletes) and an integer-state `Ticket`,
//! and the test application.

#![allow(dead_code)]

use enums_for_rust_laravel::Helpers;
use laravel::foundation::ApplicationBuilder;
use laravel::model::{Changes, Hooks, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use lifecycle_for_rust_laravel::SoftDeletable;
use lifecycle_for_rust_laravel::data::FieldErrors;
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleServiceProvider, LifecycleSubject, Lifecycles, StateEnum,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

laravel::db::migrations!(fn fixture_migrations = "tests/migrations");

pub const DIR: &str = env!("CARGO_MANIFEST_DIR");

#[model(morph = "User")]
pub struct User {
    pub id: i64,
    #[default]
    pub name: String,
    #[default]
    pub admin: bool,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Helpers)]
#[serde(rename_all = "snake_case")]
pub enum ListingStatus {
    Draft,
    Active,
    Closed,
    Expired,
    Archived,
}

impl StateEnum for ListingStatus {}

/// The README's definition, as the PHP twin's fixture declares it.
pub struct ListingLifecycle;

fn note(payload: &lifecycle_for_rust_laravel::Payload) -> FieldErrors {
    let mut errors = FieldErrors::new();
    match payload.get("note") {
        None | Some(Value::Null) => {}
        Some(Value::String(note)) if note.chars().count() <= 500 => {}
        Some(Value::String(_)) => {
            errors.insert(
                "note".to_owned(),
                vec!["The note field must not be greater than 500 characters.".to_owned()],
            );
        }
        Some(_) => {
            errors.insert("note".to_owned(), vec!["The note field must be a string.".to_owned()]);
        }
    }
    errors
}

impl Definition for ListingLifecycle {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle
            .states_of::<ListingStatus>()
            .initial(ListingStatus::Draft)
            .terminal([ListingStatus::Archived]);
        lifecycle
            .state(ListingStatus::Active)
            .ttl("30 days")
            .grace("3 days")
            .warn_before(["7 days", "1 day"])
            .expires_via("expire")
            .quota(5, ["user_id"])
            .stamps(["published_at"]);
        lifecycle
            .transition("publish")
            .from([ListingStatus::Draft])
            .to(ListingStatus::Active)
            .authorize(async |context| {
                let owner = context.subject.get::<i64>("user_id");
                context
                    .actor
                    .is_some_and(|actor| owner.is_some_and(|owner| actor.id == owner.into()))
            })
            .allow_system();
        lifecycle
            .transition("close")
            .from([ListingStatus::Active])
            .to(ListingStatus::Closed)
            .payload_fields(["note"])
            .validate_payload(note);
        lifecycle
            .transition("reopen")
            .from([ListingStatus::Closed])
            .to(ListingStatus::Active)
            .max_occurrences(3)
            .cooldown("1 hour")
            .requires_reason()
            .payload_fields(["note"])
            .validate_payload(note);
        lifecycle
            .transition("expire")
            .from([ListingStatus::Active])
            .to(ListingStatus::Expired)
            .system_only();
        lifecycle
            .transition("reactivate")
            .from([ListingStatus::Expired])
            .to(ListingStatus::Active);
        lifecycle
            .transition("archive")
            .from(["*"])
            .to(ListingStatus::Archived)
            .irreversible();
    }
}

#[model(hooks, morph = "listing")]
pub struct Listing {
    pub id: i64,
    pub user_id: Option<i64>,
    #[default]
    pub title: String,
    pub status: Option<String>,
    pub published_at: Option<Timestamp>,
    pub expires_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
    pub deleted_at: Option<Timestamp>,
}

impl SoftDeletable for Listing {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");
}

impl LifecycleSubject for Listing {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("status", &ListingLifecycle);
    }
}

impl Hooks for Listing {
    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        self.guard_state_writes(changes).await
    }
}

/// Integer states, two lifecycles.
pub struct TicketPriority;

impl Definition for TicketPriority {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle.states([1_i64, 2, 3]).initial(1_i64).terminal([3_i64]);
        lifecycle.state(1_i64).label("Low");
        lifecycle.state(2_i64).label("High");
        lifecycle.state(3_i64).label("Done");
        lifecycle.transition("raise").from([1_i64]).to(2_i64).reversible();
        lifecycle.transition("finish").from(["*"]).to(3_i64);
    }
}

pub struct TicketStage;

impl Definition for TicketStage {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle
            .states(["new", "open", "closed"])
            .initial("new")
            .terminal(["closed"]);
        lifecycle
            .transition("open")
            .from(["new"])
            .to("open")
            .reversible()
            .allow_system();
        lifecycle
            .transition("close")
            .from(["open"])
            .to("closed")
            .allow_system()
            .payload_fields(["note"]);
    }
}

#[model(morph = "ticket")]
pub struct Ticket {
    pub id: i64,
    pub priority: Option<i64>,
    pub stage: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for Ticket {}

impl LifecycleSubject for Ticket {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles
            .attach("priority", &TicketPriority)
            .attach("stage", &TicketStage);
    }
}

pub fn provider() -> LifecycleServiceProvider {
    LifecycleServiceProvider::new().subject::<Listing>().subject::<Ticket>()
}

pub fn configure() -> ApplicationBuilder {
    configure_with(provider())
}

/// The test application with another provider setup.
pub fn configure_with(provider: LifecycleServiceProvider) -> ApplicationBuilder {
    testing_for_rust_laravel::app::configure(DIR, provider)
        .with_envs([
            (
                "DB_CONNECTION",
                std::env::var("DB_CONNECTION").unwrap_or_else(|_| "sqlite".to_owned()),
            ),
            (
                "DATABASE_URL",
                std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned()),
            ),
            ("LIFECYCLE_DISPLAY_TIMEZONE", "Europe/Bratislava".to_owned()),
        ])
        .with_migrations(fixture_migrations())
        .refresh_database()
}

pub fn create() -> Application {
    configure().create()
}

/// 2026-10-02 08:00:00 UTC, the contract scenario's clock.
pub fn contract_now() -> Timestamp {
    "2026-10-02T08:00:00Z".parse().unwrap_or_default()
}

/// Column types the engine reads, snapshots and binds back: decimal, date, uuid, time.
pub struct WidgetLifecycle;

impl Definition for WidgetLifecycle {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle
            .states(["draft", "active", "closed", "priced"])
            .initial("draft")
            .terminal(["closed"]);
        lifecycle
            .state("active")
            .quota_named(1, ["owner_id"], "per_owner")
            .stamps(["published_at"]);
        lifecycle.state("closed").quota_named(5, ["token"], "per_token");
        lifecycle.state("draft").on_exit_fn(|context| {
            record_step(&context.subject, "exit");
            Ok(())
        });
        lifecycle.state("active").on_enter_fn(|context| {
            record_step(&context.subject, "enter");
            Ok(())
        });
        lifecycle
            .state("priced")
            .quota_named(5, ["amount", "due_on"], "per_price");
        lifecycle
            .transition("publish")
            .from(["draft"])
            .to("active")
            .allow_system()
            .snapshots(["amount", "due_on", "token", "opens"]);
        lifecycle
            .transition("price")
            .from(["draft"])
            .to("priced")
            .allow_system();
        lifecycle
            .transition("touch")
            .from(["active"])
            .to("active")
            .allow_self()
            .allow_system()
            .snapshots(["published_at"]);
        lifecycle
            .transition("close")
            .from(["active"])
            .to("closed")
            .allow_system();
        lifecycle
            .transition("inspect")
            .from(["draft"])
            .to("active")
            .allow_system()
            .irreversible()
            .handled_by_fn(|context| {
                record_step(&context.subject, "handler");
                if let (Ok(mut seen), Some(id)) = (SEEN.lock(), context.subject.id()) {
                    seen.push((
                        id,
                        context.subject.get::<String>("state"),
                        context.subject.get::<String>("published_at"),
                    ));
                }
                Ok(())
            });
        lifecycle
            .transition("steal")
            .from(["draft"])
            .to("active")
            .allow_system()
            .handled_by(MoveToOwnerOne);
        lifecycle
            .transition("late")
            .from(["draft"])
            .to("active")
            .allow_system()
            .not_after("deadline", None);
        lifecycle
            .transition("stash")
            .from(["draft"])
            .to("closed")
            .allow_system()
            .snapshots(["blob"]);
    }
}

/// What the `inspect` handler saw of one widget: id, state, `published_at`.
pub type Seen = (i64, Option<String>, Option<String>);

/// Every [`Seen`] so far.
pub static SEEN: std::sync::Mutex<Vec<Seen>> = std::sync::Mutex::new(Vec::new());

/// The hooks and handlers widgets ran, in order, keyed by owner, with the state their subject held.
pub static STEPS: std::sync::Mutex<Vec<(i64, &'static str, Option<String>)>> = std::sync::Mutex::new(Vec::new());

fn record_step(subject: &lifecycle_for_rust_laravel::context::Subject, step: &'static str) {
    if let (Ok(mut steps), Some(owner)) = (STEPS.lock(), subject.get::<i64>("owner_id")) {
        steps.push((owner, step, subject.get::<String>("state")));
    }
}

/// A handler that moves the widget into owner 1's quota partition.
pub struct MoveToOwnerOne;

#[package_toolkit_for_rust_laravel::async_trait]
impl lifecycle_for_rust_laravel::context::TransitionHandler for MoveToOwnerOne {
    async fn handle(&self, context: &lifecycle_for_rust_laravel::context::TransitionContext) -> laravel::Result<()> {
        laravel::db::table("widgets")
            .filter(laravel::db::col("id").eq(context.subject.id().unwrap_or_default()))
            .update(laravel::db::Values::new().set("owner_id", 1_i64))
            .await?;
        Ok(())
    }
}

#[model(morph = "widget")]
pub struct Widget {
    pub id: i64,
    pub owner_id: Option<i64>,
    pub state: Option<String>,
    pub amount: Option<laravel::numeric::Decimal>,
    pub due_on: Option<laravel::time::civil::Date>,
    pub token: Option<laravel::str::Uuid>,
    pub opens: Option<laravel::time::civil::Time>,
    pub deadline: Option<String>,
    pub blob: Option<Vec<u8>>,
    pub published_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for Widget {}

impl LifecycleSubject for Widget {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("state", &WidgetLifecycle);
    }
}

/// The test application with `Widget` registered too.
pub fn widgets() -> Application {
    configure_with(provider().subject::<Widget>()).create()
}

/// A widget of `owner` with every typed column set.
pub async fn widget(owner: i64) -> laravel::Result<Widget> {
    laravel::model::create!(Widget {
        owner_id: Some(owner),
        state: None,
        amount: "12.50".parse::<laravel::numeric::Decimal>().ok(),
        due_on: Some(laravel::time::civil::date(2026, 12, 24)),
        token: "6f9619ff-8b86-d011-b42d-00cf4fc964ff"
            .parse::<laravel::str::Uuid>()
            .ok(),
        opens: Some(laravel::time::civil::time(9, 30, 0, 0)),
        deadline: None,
        // Not UTF-8: MySQL reports a BLOB like a TEXT column, so only bytes that aren't text are
        // unreadable on every driver.
        blob: Some(vec![0xde, 0xad, 0xbe, 0xef]),
        published_at: None,
    })
    .await
}

/// The PHP contract's rate-limited bouncer: `go` (a → b) at most twice a minute per subject.
pub struct BouncerLifecycle;

impl Definition for BouncerLifecycle {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle.states(["a", "b", "c"]).initial("a").terminal(["c"]);
        lifecycle.transition("go").from(["a"]).to("b").rate_limit(
            2,
            "1 minute",
            lifecycle_for_rust_laravel::enums::RateLimitScope::Subject,
        );
        lifecycle.transition("finish").from(["b"]).to("c");
        lifecycle.transition("back").from(["b"]).to("a");
    }
}

/// A second subject type on the `widgets` table.
#[model(table = "widgets", morph = "bouncer")]
pub struct Bouncer {
    pub id: i64,
    pub state: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl SoftDeletable for Bouncer {}

impl LifecycleSubject for Bouncer {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("state", &BouncerLifecycle);
    }
}

/// The test application with `Bouncer` registered too.
pub fn bouncers() -> Application {
    configure_with(provider().subject::<Bouncer>()).create()
}
