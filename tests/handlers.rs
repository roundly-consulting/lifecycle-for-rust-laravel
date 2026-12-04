//! What handlers see and may not do.

mod common;

use common::{SEEN, Widget, widget};
use laravel::db::{self, col};
use laravel::testing::prelude::*;
use lifecycle_for_rust_laravel::{LifecycleError, lifecycle_of};

#[laravel::test(app = common::widgets)]
async fn a_handler_sees_the_subject_after_the_state_write(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let item = widget(30).await?;
    lifecycle_of(&item).as_system().apply("inspect").await?;
    let seen = SEEN
        .lock()
        .map_or(None, |seen| seen.iter().find(|(id, _, _)| *id == item.id).cloned());
    let (_, state, published_at) = seen.unwrap_or_else(|| unreachable!("the handler did not run"));
    assert_eq!(state.as_deref(), Some("active"));
    assert!(published_at.is_some(), "the handler did not see the stamp");
    Ok(())
}

#[laravel::test(app = common::widgets)]
async fn a_handler_may_not_move_the_subject_to_another_quota_partition(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let first = widget(1).await?;
    lifecycle_of(&first).as_system().apply("publish").await?;
    let second = widget(2).await?;
    let error = lifecycle_of(&second).as_system().apply("steal").await.unwrap_err();
    assert!(
        matches!(&error, LifecycleError::InvalidUsage(message) if message.contains("[owner_id]")),
        "{error:?}"
    );
    let active: Vec<i64> = db::table("widgets")
        .filter(col("owner_id").eq(1_i64))
        .filter(col("state").eq("active"))
        .pluck("id")
        .await?;
    assert_eq!(active, [first.id]);
    assert_eq!(Widget::find(second.id).await?.and_then(|row| row.owner_id), Some(2));
    Ok(())
}
