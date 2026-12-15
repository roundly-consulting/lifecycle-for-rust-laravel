//! Quotas: at most N subjects in a state per partition, serialized by a mutex row.

use std::collections::BTreeMap;

use laravel::db::{self, Driver, Values, col};
use serde_json::Value;

use super::Target;
use super::pipeline::Evaluation;
use crate::data::Denial;
use crate::definition::{QuotaMax, QuotaRule};
use crate::enums::DenialCode;
use crate::error::LifecycleError;
use crate::keys::SubjectKey;
use crate::subject::{self, RawRow};
use crate::time;

/// The quota rows of the transition being evaluated.
pub(crate) async fn check(evaluation: &Evaluation, lock: bool) -> Result<Vec<Denial>, LifecycleError> {
    entering(
        &evaluation.target,
        &evaluation.row,
        evaluation.current(),
        &evaluation.transition.to,
        &evaluation.transition.label(),
        lock,
        &BTreeMap::new(),
    )
    .await
}

/// The quotas of entering `to` from `from` (none for a self-transition).
pub(crate) async fn entering(
    target: &Target,
    row: &RawRow,
    from: &str,
    to: &str,
    transition_label: &str,
    lock: bool,
    scope_values: &BTreeMap<String, Value>,
) -> Result<Vec<Denial>, LifecycleError> {
    if from == to {
        return Ok(Vec::new());
    }
    let state = target.definition.state(to)?;
    let mut quotas: Vec<&QuotaRule> = state.quotas.iter().collect();
    quotas.sort_by(|a, b| a.name.cmp(&b.name));
    let subject = target.subject(row);
    let mut denials = Vec::new();
    for quota in quotas {
        let max = match &quota.max {
            QuotaMax::Fixed(max) => *max,
            QuotaMax::Dynamic(resolve) => resolve(&subject),
        };
        if max < 0 {
            return Err(LifecycleError::usage(format!(
                "The quota [{}] resolved to a negative maximum ({max}).",
                quota.name
            )));
        }
        let params = |current: i64| {
            vec![
                ("max".to_owned(), Value::from(max)),
                ("current".to_owned(), Value::from(current)),
                ("state".to_owned(), Value::String(state.label())),
                ("transition".to_owned(), Value::String(transition_label.to_owned())),
            ]
        };
        let mut values: Vec<(String, Value)> = Vec::new();
        for column in &quota.scope {
            if !target.entry.columns.contains(&column.as_str()) {
                return Err(LifecycleError::QuotaScope(format!(
                    "The quota [{}] is scoped by [{column}], which the table [{}] does not have.",
                    quota.name, target.entry.table
                )));
            }
            let value = match scope_values.get(column) {
                Some(value) => value.clone(),
                None => row.stored(column)?,
            };
            values.push((column.clone(), value));
        }
        let key = scope_key(values.iter().map(|(_, value)| value))?;
        if key.len() > 191 {
            return Err(LifecycleError::QuotaScope(format!(
                "The scope values of the quota [{}] encode to more than 191 characters.",
                quota.name
            )));
        }
        if max == 0 {
            denials.push(Denial::code(DenialCode::QuotaExceeded, params(0)).source("quota"));
            continue;
        }
        if lock {
            mutex(target, &quota.name, &key).await?;
        }
        let encoded = target.encode(&state.key);
        let mut query = db::table(target.entry.table)
            .filter(col(target.lifecycle.as_str()).eq(state_value(&encoded)))
            .filter(col(target.entry.key).ne(target.id));
        for (column, value) in &values {
            query = match value {
                Value::Null => query.filter(col(column.as_str()).is_null()),
                value => query.filter(col(column.as_str()).eq(subject::typed(value, row.kind(column)))),
            };
        }
        if let Some(deleted_at) = target.entry.deleted_at {
            query = query.filter(col(deleted_at).is_null());
        }
        let query = if lock && count_takes_locks(db::default_connection()?.driver()) {
            query.lock_for_update()
        } else {
            query
        };
        let limit = u64::try_from(max).unwrap_or(u64::MAX);
        let current = query.limit(limit).pluck::<SubjectKey>(target.entry.key).await?.len();
        let current = i64::try_from(current).unwrap_or(i64::MAX);
        if current >= max {
            denials.push(Denial::code(DenialCode::QuotaExceeded, params(current.min(max))).source("quota"));
        }
    }
    Ok(denials)
}

/// The partition's mutex key, as PHP's `json_encode($values, JSON_UNESCAPED_UNICODE)` writes
/// it: `/` escaped as `\/` and the line terminators U+2028/U+2029 as `\u2028`/`\u2029`, so
/// both twins lock the same `lifecycle_quota_locks` row.
fn scope_key<'a>(values: impl Iterator<Item = &'a Value>) -> Result<String, LifecycleError> {
    let json =
        serde_json::to_string(&values.collect::<Vec<_>>()).map_err(|error| LifecycleError::usage(error.to_string()))?;
    Ok(json
        .replace('/', "\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
}

/// Whether the count after the mutex must be a locking read (PHP `QuotaGate::countTakesLocks`):
/// PostgreSQL (READ COMMITTED) and SQLite see the previous mutex holder's commit with a plain
/// count; MySQL/MariaDB, never switched to READ COMMITTED here (D-h), need a current read.
const fn count_takes_locks(driver: Driver) -> bool {
    !matches!(driver, Driver::Postgres | Driver::Sqlite)
}

/// Refuses a transition whose handler or hooks moved the subject to another partition of a
/// quota on the state it enters (PHP `guardQuotaScope`): the count and the mutex were for the
/// stored values.
pub(crate) fn guard_scope(
    target: &Target,
    to: &str,
    same: bool,
    counted: &RawRow,
    fresh: &RawRow,
) -> Result<(), LifecycleError> {
    if same {
        return Ok(());
    }
    for quota in &target.definition.state(to)?.quotas {
        for column in &quota.scope {
            if fresh.json(column) != counted.json(column) {
                return Err(LifecycleError::usage(format!(
                    "The quota scope column [{column}] of [{}] changed during a transition into a state with that quota. The quota counts the stored partition, so save the column on its own, before or after the transition.",
                    target.describe()
                )));
            }
        }
    }
    Ok(())
}

enum StateValue {
    Int(i64),
    Text(String),
}

impl laravel::db::IntoExpr for StateValue {
    fn into_expr(self) -> laravel::db::Expr {
        match self {
            Self::Int(int) => int.into_expr(),
            Self::Text(text) => text.into_expr(),
        }
    }
}

fn state_value(encoded: &Value) -> StateValue {
    match encoded {
        Value::Number(number) => StateValue::Int(number.as_i64().unwrap_or_default()),
        Value::String(text) => StateValue::Text(text.clone()),
        other => StateValue::Text(other.to_string()),
    }
}

/// Locks the quota partition's mutex row, inserting it when missing.
async fn mutex(target: &Target, quota: &str, scope_key: &str) -> Result<(), LifecycleError> {
    let find = || {
        db::table("lifecycle_quota_locks")
            .filter(col("subject_type").eq(target.entry.morph))
            .filter(col("lifecycle").eq(target.lifecycle.clone()))
            .filter(col("quota").eq(quota.to_owned()))
            .filter(col("scope_key").eq(scope_key.to_owned()))
            .lock_for_update()
    };
    if find().first::<RawRow>().await?.is_some() {
        return Ok(());
    }
    db::table("lifecycle_quota_locks")
        .insert_or_ignore(
            Values::new()
                .set("subject_type", target.entry.morph)
                .set("lifecycle", target.lifecycle.clone())
                .set("quota", quota.to_owned())
                .set("scope_key", scope_key.to_owned())
                .set("created_at", time::now()),
        )
        .await?;
    find().first::<RawRow>().await?;
    Ok(())
}

/// A state as the host column stores it, bound with its type.
pub(crate) fn bind_state(encoded: &Value) -> impl laravel::db::IntoExpr {
    state_value(encoded)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_scope_key_is_encoded_like_php_json_encode() {
        let values = [json!("a/b"), json!(1), Value::Null, json!("ž\u{2028}x")];
        assert_eq!(
            scope_key(values.iter()).ok().as_deref(),
            Some(r#"["a\/b",1,null,"ž\u2028x"]"#)
        );
    }

    #[test]
    fn only_mysql_counts_with_a_locking_read() {
        // PHP QuotaGate::countTakesLocks: pgsql (READ COMMITTED) and sqlite read the previous
        // mutex holder's commit with a plain count; MySQL/MariaDB without the READ COMMITTED
        // switch (not offered, D-h) need a locking read.
        assert!(!count_takes_locks(Driver::Postgres));
        assert!(!count_takes_locks(Driver::Sqlite));
        assert!(count_takes_locks(Driver::MySql));
        assert!(count_takes_locks(Driver::MariaDb));
    }
}
