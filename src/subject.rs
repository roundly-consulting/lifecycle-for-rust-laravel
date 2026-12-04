//! Host models with lifecycles: the registration, the type-erased row access and the tenant
//! context hook.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use laravel::db::{self, AnyRow, FromRow, Values, col};
use laravel::model::{Changes, Model};
use laravel::numeric::Decimal;
use laravel::time::Timestamp;
use laravel::time::civil::{Date, DateTime};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
use serde_json::{Map, Number, Value};

use crate::config::LifecycleConfig;
use crate::context::Subject;
use crate::data::{Payload, TransitionResult};
use crate::definition::{CompiledDefinition, Definition, LifecycleBuilder};
use crate::error::LifecycleError;
use crate::handle::LifecycleHandle;

/// A host model with one or more lifecycles (the PHP `LifecycleSubject` + `HasLifecycle`).
///
/// ```ignore
/// #[model(morph = "listing")]
/// pub struct Listing { pub id: i64, pub status: Option<String>, /* … */ }
///
/// impl LifecycleSubject for Listing {
///     fn lifecycles(lifecycles: &mut Lifecycles) {
///         lifecycles.attach("status", ListingLifecycle);
///     }
/// }
/// ```
///
/// Register it with `LifecycleServiceProvider::new().subject::<Listing>()`. Only integer keys
/// are supported.
pub trait LifecycleSubject: Model<Key = i64> + Send + Sync + 'static {
    /// Attaches a definition to each lifecycle column, the first one being the default.
    fn lifecycles(lifecycles: &mut Lifecycles);

    /// The soft-delete column, when the model emulates soft deletes.
    const DELETED_AT: Option<&'static str> = None;

    /// The lifecycle `attribute` (the first one when `None`) of this subject.
    fn lifecycle(&self, attribute: Option<&str>) -> LifecycleHandle {
        let handle = LifecycleHandle::new(ModelRef::new(Self::META.morph, *Self::META.key.get(self)));
        match attribute {
            Some(attribute) => handle.on(attribute),
            None => handle,
        }
    }

    /// Applies the transition `name` of the first lifecycle, with `payload`.
    fn transition(
        &self,
        name: &str,
        payload: Payload,
    ) -> impl Future<Output = Result<TransitionResult, LifecycleError>> + Send {
        let handle = self.lifecycle(None).with(payload);
        let name = name.to_owned();
        async move { handle.apply(&name).await }
    }

    /// Whether the transition `name` of the first lifecycle is allowed now.
    fn can_transition(&self, name: &str) -> impl Future<Output = Result<bool, LifecycleError>> + Send {
        let handle = self.lifecycle(None);
        let name = name.to_owned();
        async move { handle.can(&name).await }
    }

    /// Refuses an update that writes a lifecycle column around the engine. Call it from the
    /// model's `Hooks::updating` (as the PHP twin's `updating` observer does) while
    /// `LIFECYCLE_STRICT_WRITES` is on; [`allow_direct_writes`] lets a block through.
    ///
    /// ```ignore
    /// impl Hooks for Listing {
    ///     async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
    ///         self.guard_state_writes(changes).await
    ///     }
    /// }
    /// ```
    fn guard_state_writes(&self, changes: &Changes<Self>) -> impl Future<Output = laravel::Result<()>> + Send {
        let changed: Vec<&'static str> = changes.columns().collect();
        let id = *Self::META.key.get(self);
        async move {
            if !LifecycleConfig::current().strict_writes || direct_writes_allowed() {
                return Ok(());
            }
            let entry = subjects().await?.get(Self::META.morph)?;
            for (attribute, _) in &entry.lifecycles {
                if changed.contains(&attribute.as_str()) {
                    return Err(LifecycleError::DirectStateWrite {
                        subject: entry.describe(id),
                        attribute: attribute.clone(),
                    }
                    .into());
                }
            }
            Ok(())
        }
    }
}

const DIRECT_WRITES: &str = "lifecycle.allow_direct_writes";

/// Whether [`allow_direct_writes`] is running.
#[must_use]
pub fn direct_writes_allowed() -> bool {
    laravel::context::get_hidden::<u32>(DIRECT_WRITES).is_some_and(|depth| depth > 0)
}

/// Runs `work` with direct writes of lifecycle columns allowed (seeders, imports): the next
/// write is adopted into the history instead of refused.
pub async fn allow_direct_writes<F: Future>(work: F) -> F::Output {
    let depth = laravel::context::get_hidden::<u32>(DIRECT_WRITES).unwrap_or(0);
    laravel::context::add_hidden(DIRECT_WRITES, depth + 1);
    let output = work.await;
    if depth == 0 {
        laravel::context::forget_hidden(DIRECT_WRITES);
    } else {
        laravel::context::add_hidden(DIRECT_WRITES, depth);
    }
    output
}

/// The lifecycle columns of a subject type.
#[derive(Default)]
pub struct Lifecycles {
    pub(crate) attached: Vec<(String, String, LifecycleBuilder)>,
}

impl Lifecycles {
    /// Attaches `definition` to the column `attribute`.
    pub fn attach(&mut self, attribute: &str, definition: &impl Definition) -> &mut Self {
        let mut builder = LifecycleBuilder::default();
        definition.define(&mut builder);
        self.attached.push((attribute.to_owned(), definition.name(), builder));
        self
    }
}

/// A registered subject type.
#[derive(Debug)]
pub struct SubjectEntry {
    /// The morph name.
    pub morph: &'static str,
    /// The struct's name.
    pub name: &'static str,
    /// The table.
    pub table: &'static str,
    /// The key column.
    pub key: &'static str,
    /// The managed `updated_at` column.
    pub updated_at: Option<&'static str>,
    /// The soft-delete column.
    pub deleted_at: Option<&'static str>,
    /// Every column of the model.
    pub columns: Vec<&'static str>,
    /// Lifecycle column → compiled definition, in declaration order.
    pub lifecycles: Vec<(String, Arc<CompiledDefinition>)>,
}

impl SubjectEntry {
    pub(crate) fn of<M: LifecycleSubject>() -> Result<Self, LifecycleError> {
        let mut lifecycles = Lifecycles::default();
        M::lifecycles(&mut lifecycles);
        let mut compiled = Vec::new();
        for (attribute, name, builder) in &lifecycles.attached {
            compiled.push((attribute.clone(), Arc::new(CompiledDefinition::compile(name, builder)?)));
        }
        if compiled.is_empty() {
            return Err(LifecycleError::UnknownLifecycle(format!(
                "The model [{}] declares no lifecycle at all.",
                M::META.name
            )));
        }
        Ok(Self {
            morph: M::META.morph,
            name: M::META.name,
            table: M::META.table,
            key: M::META.key.name(),
            updated_at: M::META.updated_at.as_ref().map(|stamp| stamp.name),
            deleted_at: M::DELETED_AT,
            columns: M::META.columns.iter().map(|field| field.name).collect(),
            lifecycles: compiled,
        })
    }

    /// The lifecycle `name`, or the first one.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::UnknownLifecycle`] when the model has no such lifecycle.
    pub fn lifecycle(&self, name: Option<&str>) -> Result<(&str, &Arc<CompiledDefinition>), LifecycleError> {
        let found = match name {
            None => self.lifecycles.first(),
            Some(name) => self.lifecycles.iter().find(|(attribute, _)| attribute == name),
        };
        found
            .map(|(attribute, definition)| (attribute.as_str(), definition))
            .ok_or_else(|| {
                LifecycleError::UnknownLifecycle(format!(
                    "The model [{}] declares no lifecycle on [{}].",
                    self.name,
                    name.unwrap_or_default()
                ))
            })
    }

    /// `type #id`.
    #[must_use]
    pub fn describe(&self, id: i64) -> String {
        format!("{} #{id}", self.morph)
    }

    /// A reference.
    #[must_use]
    pub fn reference(&self, id: i64) -> ModelRef {
        ModelRef::new(self.morph, id)
    }
}

/// Every registered subject type, by morph name (a container service).
#[derive(Default)]
pub struct Subjects {
    entries: RwLock<HashMap<String, Arc<SubjectEntry>>>,
    errors: RwLock<Vec<LifecycleError>>,
}

impl Subjects {
    pub(crate) fn register<M: LifecycleSubject>(&self) {
        match SubjectEntry::of::<M>() {
            Ok(entry) => {
                if let Ok(mut entries) = self.entries.write() {
                    entries.insert(entry.morph.to_owned(), Arc::new(entry));
                }
            }
            Err(error) => {
                if let Ok(mut errors) = self.errors.write() {
                    errors.push(error);
                }
            }
        }
    }

    pub(crate) fn errors(&self) -> Vec<LifecycleError> {
        self.errors.read().map_or_default(|errors| errors.clone())
    }

    /// The entry of a morph name.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::UnknownLifecycle`] for an unregistered type.
    pub fn get(&self, morph: &str) -> Result<Arc<SubjectEntry>, LifecycleError> {
        self.entries.read().ok().and_then(|entries| entries.get(morph).cloned()).ok_or_else(|| {
            LifecycleError::UnknownLifecycle(format!(
                "The model [{morph}] is not a registered lifecycle subject; register it with LifecycleServiceProvider::subject()."
            ))
        })
    }

    /// Every entry, by morph name.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<SubjectEntry>> {
        let mut all: Vec<Arc<SubjectEntry>> = self
            .entries
            .read()
            .map_or_default(|entries| entries.values().cloned().collect());
        all.sort_by(|a, b| a.morph.cmp(b.morph));
        all
    }
}

/// The registry of the running application.
pub(crate) async fn subjects() -> Result<Arc<Subjects>, LifecycleError> {
    Ok(Arc::from(laravel::resolve::<Subjects>().await?))
}

/// The entry of a reference, and its integer key.
pub(crate) async fn resolve(reference: &ModelRef) -> Result<(Arc<SubjectEntry>, i64), LifecycleError> {
    let entry = subjects().await?.get(&reference.kind)?;
    let RefKey::Int(id) = reference.id else {
        return Err(LifecycleError::usage(format!(
            "Only integer subject keys are supported, [{}] given.",
            reference.id
        )));
    };
    Ok((entry, id))
}

/// One stored value, with the type the database decoded it as.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    /// NULL.
    Null,
    /// An integer (also SQLite booleans).
    Int(i64),
    /// A float.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// Text (also SQLite dates and JSON).
    Text(String),
    /// A time zone aware timestamp.
    Instant(Timestamp),
    /// A naive date and time.
    Civil(DateTime),
    /// A date.
    Date(Date),
    /// A JSON document.
    Json(Value),
    /// A decimal.
    Decimal(Decimal),
}

impl Cell {
    fn read(row: &AnyRow, index: usize) -> Self {
        macro_rules! attempt {
            ($($ty:ty => $make:expr),* $(,)?) => {$(
                if let Ok(value) = row.try_get::<Option<$ty>>(index) {
                    return value.map_or(Self::Null, $make);
                }
            )*};
        }
        attempt!(
            i64 => Self::Int,
            f64 => Self::Float,
            bool => Self::Bool,
            String => Self::Text,
            Timestamp => Self::Instant,
            DateTime => Self::Civil,
            Date => Self::Date,
            Value => Self::Json,
            Decimal => Self::Decimal,
        );
        Self::Null
    }

    /// The value as JSON: dates as stored text (`Y-m-d H:i:s`), decimals as text.
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Int(value) => Value::from(*value),
            Self::Float(value) => Number::from_f64(*value).map_or(Value::Null, Value::Number),
            Self::Bool(value) => Value::Bool(*value),
            Self::Text(value) => Value::String(value.clone()),
            Self::Instant(value) => Value::String(crate::time::stored(*value)),
            Self::Civil(value) => Value::String(value.strftime("%Y-%m-%d %H:%M:%S").to_string()),
            Self::Date(value) => Value::String(value.strftime("%Y-%m-%d").to_string()),
            Self::Json(value) => value.clone(),
            Self::Decimal(value) => Value::String(value.to_string()),
        }
    }

    /// The value as text (a state value).
    #[must_use]
    pub fn as_text(&self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Text(text) => Some(text.clone()),
            other => match other.to_json() {
                Value::String(text) => Some(text),
                value => Some(value.to_string()),
            },
        }
    }

    /// The value as an instant (a date column read by a deadline or an expiry).
    #[must_use]
    pub fn as_instant(&self) -> Option<Timestamp> {
        match self {
            Self::Instant(value) => Some(*value),
            Self::Civil(value) => value
                .to_zoned_datetime(laravel::time::tz::TimeZone::UTC)
                .ok()
                .map(|zoned| zoned.timestamp()),
            Self::Date(value) => value
                .to_zoned_datetime(laravel::time::tz::TimeZone::UTC)
                .ok()
                .map(|zoned| zoned.timestamp()),
            Self::Text(text) => crate::time::parse(text),
            _ => None,
        }
    }
}

/// A host row: every column, in the order the database returned them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RawRow(pub Vec<(String, Cell)>);

impl FromRow for RawRow {
    fn from_row(row: &AnyRow) -> laravel::Result<Self> {
        let names: Vec<String> = row.column_names().into_iter().map(ToOwned::to_owned).collect();
        Ok(Self(
            names
                .into_iter()
                .enumerate()
                .map(|(index, name)| (name, Cell::read(row, index)))
                .collect(),
        ))
    }
}

impl RawRow {
    /// A column.
    #[must_use]
    pub fn cell(&self, column: &str) -> Option<&Cell> {
        self.0.iter().find(|(name, _)| name == column).map(|(_, cell)| cell)
    }

    /// The row as the context guards see.
    #[must_use]
    pub fn subject(&self, entry: &SubjectEntry, id: i64) -> Subject {
        let attributes: Map<String, Value> = self
            .0
            .iter()
            .map(|(name, cell)| (name.clone(), cell.to_json()))
            .collect();
        Subject {
            reference: Some(entry.reference(id)),
            attributes,
        }
    }

    /// A column as JSON (`null` when missing).
    #[must_use]
    pub fn json(&self, column: &str) -> Value {
        self.cell(column).map_or(Value::Null, Cell::to_json)
    }

    /// Whether the row is soft-deleted.
    #[must_use]
    pub fn trashed(&self, entry: &SubjectEntry) -> bool {
        entry
            .deleted_at
            .is_some_and(|column| self.cell(column).is_some_and(|cell| *cell != Cell::Null))
    }
}

/// Reads (and locks, inside a transaction) a subject's row.
pub(crate) async fn read(entry: &SubjectEntry, id: i64, lock: bool) -> Result<Option<RawRow>, LifecycleError> {
    let query = db::table(entry.table).filter(col(entry.key).eq(id));
    let query = if lock { query.lock_for_update() } else { query };
    Ok(query.first::<RawRow>().await?)
}

/// A JSON value as a bound value, typed like the column's current `hint`.
pub(crate) fn bind(values: Values, column: &str, value: &Value, hint: Option<&Cell>) -> Values {
    match (value, hint) {
        // An untyped SQL `null`: PostgreSQL refuses a text-typed NULL in a timestamp column.
        (Value::Null, _) => values.set(column, Option::<laravel::db::Expr>::None),
        (Value::Bool(flag), _) => values.set(column, *flag),
        (Value::Number(number), _) => match number.as_i64() {
            Some(int) => values.set(column, int),
            None => values.set(column, number.as_f64().unwrap_or_default()),
        },
        (Value::String(text), Some(Cell::Instant(_) | Cell::Civil(_))) => match crate::time::parse(text) {
            Some(instant) => values.set(column, instant),
            None => values.set(column, text.clone()),
        },
        (Value::String(text), Some(Cell::Json(_))) => values.set(column, Value::String(text.clone())),
        (Value::String(text), _) => values.set(column, text.clone()),
        (other, _) => values.set(column, other.clone()),
    }
}

/// Runs the package's work on a subject inside its tenant context (the PHP
/// `RestoresSubjectContext`; teams-for-rust-laravel will ship one). Bind yours with
/// `app.instance_as(Arc::new(MyContext) as Arc<dyn RestoresSubjectContext>)`.
#[async_trait]
pub trait RestoresSubjectContext: Send + Sync {
    /// Enters the subject's context before the package acts on it outside the caller's own
    /// context (due schedules, warnings, retries, adoption).
    ///
    /// # Errors
    ///
    /// [`LifecycleError::SubjectContextUnavailable`] when the tenant is gone: the work is skipped.
    async fn enter(&self, subject: &Subject) -> Result<(), LifecycleError>;

    /// Leaves it again, also after a failure.
    async fn leave(&self, _subject: &Subject) {}
}

/// No tenant context.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSubjectContext;

#[async_trait]
impl RestoresSubjectContext for NoSubjectContext {
    async fn enter(&self, _subject: &Subject) -> Result<(), LifecycleError> {
        Ok(())
    }
}
