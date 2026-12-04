//! Quotas: at most N subjects in a state per partition, serialized by a mutex row.

use std::collections::BTreeMap;

use laravel::db::{self, Values, col};
use serde_json::Value;

use super::Target;
use super::pipeline::Evaluation;
use crate::data::Denial;
use crate::definition::{QuotaMax, QuotaRule};
use crate::enums::DenialCode;
use crate::error::LifecycleError;
use crate::subject::{Cell, RawRow};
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
            let value = scope_values.get(column).cloned().unwrap_or_else(|| row.json(column));
            values.push((column.clone(), value));
        }
        let key = serde_json::to_string(&values.iter().map(|(_, value)| value).collect::<Vec<_>>())
            .map_err(|error| LifecycleError::usage(error.to_string()))?;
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
                Value::Bool(flag) => query.filter(col(column.as_str()).eq(*flag)),
                Value::Number(number) => match number.as_i64() {
                    Some(int) => query.filter(col(column.as_str()).eq(int)),
                    None => query.filter(col(column.as_str()).eq(number.as_f64().unwrap_or_default())),
                },
                Value::String(text) => match row.cell(column) {
                    Some(Cell::Instant(_) | Cell::Civil(_)) => match time::parse(text) {
                        Some(instant) => query.filter(col(column.as_str()).eq(instant)),
                        None => query.filter(col(column.as_str()).eq(text.clone())),
                    },
                    _ => query.filter(col(column.as_str()).eq(text.clone())),
                },
                other => query.filter(col(column.as_str()).eq(other.to_string())),
            };
        }
        if let Some(deleted_at) = target.entry.deleted_at {
            query = query.filter(col(deleted_at).is_null());
        }
        let query = if lock { query.lock_for_update() } else { query };
        let limit = u64::try_from(max).unwrap_or(u64::MAX);
        let current = query.limit(limit).pluck::<i64>(target.entry.key).await?.len();
        let current = i64::try_from(current).unwrap_or(i64::MAX);
        if current >= max {
            denials.push(Denial::code(DenialCode::QuotaExceeded, params(current.min(max))).source("quota"));
        }
    }
    Ok(denials)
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
