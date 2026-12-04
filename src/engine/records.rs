//! State records: find, lock (adopting a state written outside the engine) and initialize.

use laravel::db::{self, Values, col};
use laravel::event;
use laravel::model::update;
use serde_json::{Map, Value};

use super::history::{self, NewRow};
use super::{Target, schedules};
use crate::enums::TransitionKind;
use crate::error::LifecycleError;
use crate::events::{LifecycleAdopted, LifecycleTransitioned};
use crate::models::LifecycleState;
use crate::subject::RawRow;
use crate::time;

/// The record, without locking.
pub(crate) async fn find(target: &Target) -> Result<Option<LifecycleState>, LifecycleError> {
    Ok(history::records(target).first().await?)
}

/// Locks the record, creating or adopting it from the row's state. `true` when it changed.
pub(crate) async fn lock(
    target: &Target,
    row: &mut RawRow,
    schedule_expiry: bool,
) -> Result<(LifecycleState, bool), LifecycleError> {
    let Some(raw) = target.raw_state(row) else {
        return Ok((initialize_null(target, row, schedule_expiry).await?, true));
    };
    let stored = target.key(&raw)?;
    let mut record = first_or_insert(target, &stored).await?;
    if record.version == 0 {
        adopt(target, row, &mut record, None, &stored, schedule_expiry).await?;
        return Ok((record, true));
    }
    if record.state != stored {
        let recorded = record.state.clone();
        adopt(target, row, &mut record, Some(recorded), &stored, schedule_expiry).await?;
        return Ok((record, true));
    }
    Ok((record, false))
}

/// Starts the history of a new subject (its `Created` event).
pub(crate) async fn initialize(target: &Target, row: &RawRow) -> Result<(), LifecycleError> {
    let Some(raw) = target.raw_state(row) else {
        return Ok(());
    };
    let state = target.key(&raw)?;
    let mut record = first_or_insert(target, &state).await?;
    if record.version != 0 {
        return Ok(());
    }
    append_initial(target, row, &mut record, &state, true).await
}

/// The record row, locked, inserted when missing (a unique violation means another
/// transaction inserted it first).
async fn first_or_insert(target: &Target, state: &str) -> Result<LifecycleState, LifecycleError> {
    if let Some(record) = history::records(target).lock_for_update().first().await? {
        return Ok(record);
    }
    let now = time::now();
    let values = Values::new()
        .set("subject_type", target.entry.morph)
        .set("subject_id", target.id)
        .set("lifecycle", target.lifecycle.clone())
        .set("state", state.to_owned())
        .set("entered_at", now)
        .set("version", 0_i64)
        .set("created_at", now)
        .set("updated_at", now);
    let inserted = db::transaction(async |_tx| db::table("lifecycle_states").insert(values).await).await;
    match inserted {
        Ok(_) => {}
        Err(error) if db::is_unique_violation(&error) => {}
        Err(error) => return Err(error.into()),
    }
    history::records(target)
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| LifecycleError::usage("The lifecycle state record vanished after its insert."))
}

async fn initialize_null(
    target: &Target,
    row: &mut RawRow,
    schedule_expiry: bool,
) -> Result<LifecycleState, LifecycleError> {
    let initial = target.definition.initial.clone();
    let encoded = target.encode(&initial);
    let values = crate::subject::bind(Values::new(), &target.lifecycle, &encoded, None);
    let affected = db::table(target.entry.table)
        .filter(col(target.entry.key).eq(target.id))
        .filter(col(target.lifecycle.as_str()).is_null())
        .update(values)
        .await?;
    if affected != 1 {
        return Err(LifecycleError::ConcurrentTransition {
            subject: target.describe(),
            lifecycle: target.lifecycle.clone(),
        });
    }
    set_cell(row, &target.lifecycle, &encoded);
    let mut record = first_or_insert(target, &initial).await?;
    append_initial(target, row, &mut record, &initial, schedule_expiry).await?;
    Ok(record)
}

async fn append_initial(
    target: &Target,
    row: &RawRow,
    record: &mut LifecycleState,
    state: &str,
    schedule_expiry: bool,
) -> Result<(), LifecycleError> {
    let now = time::now();
    let fresh = record.version == 0;
    let version = record.version + 1;
    let history = append(target, TransitionKind::Initial, None, state, version, None).await?;
    let previous = if fresh { None } else { Some(record.state.clone()) };
    update!(record {
        state: state.to_owned(),
        previous_state: previous,
        entered_at: now,
        version: version
    })
    .await?;
    if schedule_expiry {
        schedules::enter(target, row, state, history.id, now).await?;
    }
    Ok(())
}

async fn adopt(
    target: &Target,
    row: &RawRow,
    record: &mut LifecycleState,
    recorded: Option<String>,
    actual: &str,
    schedule_expiry: bool,
) -> Result<(), LifecycleError> {
    let now = time::now();
    let version = if recorded.is_none() { 1 } else { record.version + 1 };
    let previous_entered_at = recorded.as_ref().map(|_| record.entered_at);
    let history = append(
        target,
        TransitionKind::Adopted,
        recorded.clone(),
        actual,
        version,
        previous_entered_at,
    )
    .await?;
    update!(record {
        state: actual.to_owned(),
        previous_state: recorded.clone(),
        entered_at: now,
        version: version
    })
    .await?;
    if let Some(recorded) = &recorded {
        schedules::leave(target, recorded, history.id, now).await?;
    }
    if schedule_expiry {
        schedules::enter(target, row, actual, history.id, now).await?;
    }
    event::dispatch(LifecycleAdopted {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        recorded_state: recorded.clone(),
        actual_state: actual.to_owned(),
        history_id: history.id,
    })
    .await?;
    event::dispatch(LifecycleTransitioned {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        kind: TransitionKind::Adopted,
        transition: None,
        from: recorded,
        to: actual.to_owned(),
        actor: None,
        system: true,
        history_id: history.id,
        version,
    })
    .await?;
    Ok(())
}

async fn append(
    target: &Target,
    kind: TransitionKind,
    from: Option<String>,
    to: &str,
    version: i64,
    previous_entered_at: Option<laravel::time::Timestamp>,
) -> Result<crate::models::LifecycleTransition, LifecycleError> {
    history::insert(NewRow {
        target,
        kind,
        transition: None,
        from,
        to: to.to_owned(),
        actor: None,
        system: true,
        reason: None,
        context: None,
        snapshot: None,
        previous_entered_at,
        counter_before: None,
        version,
        reverts_id: None,
        schedule_id: None,
        idempotency_key: None,
        occurred_at: time::now(),
    })
    .await
}

/// Replaces a column of the in-memory row.
pub(crate) fn set_cell(row: &mut RawRow, column: &str, value: &Value) {
    let cell = match value {
        Value::Null => crate::subject::Cell::Null,
        Value::Number(number) => number
            .as_i64()
            .map_or(crate::subject::Cell::Null, crate::subject::Cell::Int),
        Value::String(text) => crate::subject::Cell::Text(text.clone()),
        Value::Bool(flag) => crate::subject::Cell::Bool(*flag),
        other => crate::subject::Cell::Json(other.clone()),
    };
    match row.0.iter_mut().find(|(name, _)| name == column) {
        Some((_, existing)) => *existing = cell,
        None => row.0.push((column.to_owned(), cell)),
    }
}

/// `{transition: {count, last_at}}` helpers (the PHP `CounterBook`).
pub(crate) mod counters {
    use super::{Map, Value};
    use crate::time;
    use laravel::time::Timestamp;

    pub(crate) fn entry(counters: Option<&Value>, transition: &str) -> Option<Value> {
        counters.and_then(|counters| counters.get(transition)).cloned()
    }

    pub(crate) fn count(counters: Option<&Value>, transition: &str) -> i64 {
        entry(counters, transition)
            .and_then(|entry| entry.get("count").cloned())
            .and_then(|count| {
                count
                    .as_i64()
                    .or_else(|| count.as_str().and_then(|text| text.parse().ok()))
            })
            .unwrap_or(0)
    }

    pub(crate) fn last_at(counters: Option<&Value>, transition: &str) -> Option<Timestamp> {
        entry(counters, transition)
            .and_then(|entry| entry.get("last_at").and_then(Value::as_str).map(ToOwned::to_owned))
            .and_then(|text| time::parse(&text))
    }

    pub(crate) fn increment(counters: Option<&Value>, transition: &str, now: Timestamp) -> Value {
        let mut map = counters.and_then(Value::as_object).cloned().unwrap_or_default();
        let next = count(counters, transition) + 1;
        let mut entry = Map::new();
        entry.insert("count".to_owned(), Value::from(next));
        entry.insert("last_at".to_owned(), Value::String(time::stored(now)));
        map.insert(transition.to_owned(), Value::Object(entry));
        Value::Object(map)
    }

    pub(crate) fn restore(counters: Option<&Value>, transition: &str, entry: Option<&Value>) -> Option<Value> {
        let mut map = counters.and_then(Value::as_object).cloned().unwrap_or_default();
        match entry {
            None | Some(Value::Null) => {
                map.remove(transition);
            }
            Some(entry) => {
                map.insert(transition.to_owned(), entry.clone());
            }
        }
        if map.is_empty() { None } else { Some(Value::Object(map)) }
    }
}
