//! Host columns of every type the engine reads, snapshots and writes back, on each driver.

// Integer subjects and actors: the `uuid-keys` / `ulid-keys` / `uuid-actor-keys` /
// `ulid-actor-keys` builds run tests/string_keys.rs.
#![cfg(not(any(
    feature = "uuid-keys",
    feature = "ulid-keys",
    feature = "uuid-actor-keys",
    feature = "ulid-actor-keys"
)))]

mod common;

use common::{Widget, widget};
use laravel::db::{self, Values, col};
use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::{DenialCode, LifecycleError, lifecycle_of};
use serde_json::json;

#[laravel::test(app = common::widgets)]
async fn rollback_restores_decimal_date_uuid_and_time_snapshots(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let item = widget(1).await?;
    let handle = lifecycle_of(&item).as_system();
    let applied = handle.apply("publish").await?;
    let snapshot = applied.record.snapshot.unwrap_or_default();
    assert!(
        !snapshot["before"]["opens"].is_null(),
        "a time column was read as NULL: {snapshot}"
    );
    assert!(
        !snapshot["before"]["token"].is_null(),
        "a uuid column was read as NULL: {snapshot}"
    );
    // PHP's spelling of each value: PDO hands back a decimal's stored text, except SQLite's
    // `numeric` column, which stores a float.
    let amount = if db::default_connection()?.driver() == db::Driver::Sqlite {
        json!(12.5)
    } else {
        json!("12.50")
    };
    assert_eq!(
        (
            &snapshot["before"]["amount"],
            &snapshot["before"]["due_on"],
            &snapshot["before"]["opens"]
        ),
        (&amount, &json!("2026-12-24"), &json!("09:30:00")),
        "{snapshot}"
    );
    handle.rollback(false).await?;
    let fresh = Widget::find(item.id).await?.unwrap_or_else(|| unreachable!());
    assert_eq!(
        (fresh.amount, fresh.due_on, fresh.token, fresh.opens),
        (item.amount, item.due_on, item.token, item.opens)
    );
    Ok(())
}

#[laravel::test(app = common::widgets)]
async fn a_multi_step_rollback_restores_a_timestamp_twice(app: Application) -> laravel::Result<()> {
    let item = widget(2).await?;
    let handle = lifecycle_of(&item).as_system();
    let published = handle.apply("publish").await?;
    let stamped = Widget::find(item.id).await?.and_then(|fresh| fresh.published_at);
    app.travel(1.hours());
    handle.apply("touch").await?;
    app.travel(1.hours());
    handle.apply("touch").await?;
    let result = handle.rollback_to(published.record.id, false).await?;
    assert_eq!(result.reverted.len(), 2);
    let fresh = Widget::find(item.id).await?.and_then(|fresh| fresh.published_at);
    assert_eq!(fresh, stamped);
    Ok(())
}

#[laravel::test(app = common::widgets)]
async fn a_forced_rollback_restores_a_timestamp_that_is_null_now(app: Application) -> laravel::Result<()> {
    let item = widget(3).await?;
    let before: laravel::time::Timestamp = "2026-01-01T10:00:00Z".parse().unwrap_or_default();
    db::table("widgets")
        .filter(col("id").eq(item.id))
        .update(Values::new().set("published_at", before))
        .await?;
    let handle = lifecycle_of(&item).as_system();
    app.travel(1.hours());
    handle.apply("publish").await?;
    db::table("widgets")
        .filter(col("id").eq(item.id))
        .update(Values::new().set("published_at", Option::<laravel::db::Expr>::None))
        .await?;
    handle.rollback(true).await?;
    let fresh = Widget::find(item.id).await?.and_then(|fresh| fresh.published_at);
    assert_eq!(fresh, Some(before));
    Ok(())
}

#[laravel::test(app = common::widgets)]
async fn a_quota_scoped_by_a_uuid_column_counts_its_partition(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let item = widget(4).await?;
    let handle = lifecycle_of(&item).as_system();
    handle.apply("publish").await?;
    assert_eq!(handle.apply("close").await?.to, "closed");
    Ok(())
}

#[laravel::test(app = common::widgets)]
async fn a_quota_scoped_by_decimal_and_date_columns_counts_its_partition(app: Application) -> laravel::Result<()> {
    let _ = &app;
    for owner in 10..15 {
        let item = widget(owner).await?;
        lifecycle_of(&item).as_system().apply("price").await?;
    }
    let sixth = widget(15).await?;
    let error = lifecycle_of(&sixth).as_system().apply("price").await.unwrap_err();
    let codes = error
        .decision()
        .map_or_default(lifecycle_for_rust_laravel::Decision::codes);
    assert_eq!(codes, [DenialCode::QuotaExceeded.as_str()]);
    let other = widget(16).await?;
    db::table("widgets")
        .filter(col("id").eq(other.id))
        .update(Values::new().set(
            "amount",
            "99.00".parse::<laravel::numeric::Decimal>().unwrap_or_default(),
        ))
        .await?;
    assert_eq!(lifecycle_of(&other).as_system().apply("price").await?.to, "priced");
    Ok(())
}

#[laravel::test(app = common::widgets)]
async fn a_column_the_engine_cannot_read_is_refused_not_snapshotted_as_null(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let item = widget(20).await?;
    let error = lifecycle_of(&item).as_system().apply("stash").await.unwrap_err();
    assert!(
        matches!(&error, LifecycleError::InvalidUsage(message) if message.contains("[blob]")),
        "{error:?}"
    );
    assert_eq!(lifecycle_of(&item).state().await?, "draft");
    Ok(())
}

#[laravel::test(app = common::widgets)]
async fn a_deadline_column_holding_no_date_refuses_instead_of_never_blocking(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let item = widget(21).await?;
    let handle = lifecycle_of(&item).as_system();
    assert!(handle.check("late").await?.allowed, "no deadline set: open");
    for (deadline, allowed) in [("2020-10-02 10:00:00", false), ("2999-01-01", true)] {
        db::table("widgets")
            .filter(col("id").eq(item.id))
            .update(Values::new().set("deadline", deadline))
            .await?;
        assert_eq!(handle.check("late").await?.allowed, allowed, "{deadline}");
    }
    for unreadable in ["02.10.2020 10:00", ""] {
        db::table("widgets")
            .filter(col("id").eq(item.id))
            .update(Values::new().set("deadline", unreadable))
            .await?;
        let error = handle.check("late").await.unwrap_err();
        assert!(
            matches!(&error, LifecycleError::InvalidUsage(message) if message == "The attribute [deadline] must hold a date, string given."),
            "{unreadable}: {error:?}"
        );
    }
    Ok(())
}
