//! Host models with lifecycles: the registration, the type-erased row access and the tenant
//! context hook.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use laravel::db::{self, Driver, Expr, FromRow, IntoExpr, Row, Values, col};
use laravel::model::{Changes, Model};
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use laravel::time::civil::{Date, DateTime, Time};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::database::SoftDeletable;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Number, Value};

use crate::config::LifecycleConfig;
use crate::context::Subject;
use crate::data::{Payload, TransitionResult};
use crate::definition::{CompiledDefinition, Definition, LifecycleBuilder};
use crate::error::LifecycleError;
use crate::handle::LifecycleHandle;
use crate::keys::{self, SubjectKey};

/// A host model with one or more lifecycles (the PHP `LifecycleSubject` + `HasLifecycle`).
///
/// ```ignore
/// #[model(morph = "listing")]
/// pub struct Listing { pub id: i64, pub status: Option<String>, /* … */ }
///
/// // The soft-delete column, once (`impl SoftDeletable for Listing {}` without soft deletes): a
/// // trashed subject is refused, its schedules pause, and a restore resumes them.
/// impl SoftDeletable for Listing {
///     const DELETED_AT: Option<&'static str> = Some("deleted_at");
/// }
///
/// impl LifecycleSubject for Listing {
///     fn lifecycles(lifecycles: &mut Lifecycles) {
///         lifecycles.attach("status", ListingLifecycle);
///     }
/// }
/// ```
///
/// Register it with `LifecycleServiceProvider::new().subject::<Listing>()`. Its key is
/// [`SubjectKey`]: an integer, or a UUID / ULID with the `uuid-keys` / `ulid-keys` feature.
pub trait LifecycleSubject: Model<Key = SubjectKey> + SoftDeletable + Send + Sync + 'static {
    /// Attaches a definition to each lifecycle column, the first one being the default.
    fn lifecycles(lifecycles: &mut Lifecycles);

    /// The lifecycle `attribute` (the first one when `None`) of this subject.
    fn lifecycle(&self, attribute: Option<&str>) -> LifecycleHandle {
        let handle = LifecycleHandle::new(ModelRef::new(
            Self::META.morph,
            keys::subject_ref(Self::META.key.get(self)),
        ));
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
    /// **Wire it on every subject.** Without it the write reaches the database first and only
    /// the `Updated` listener refuses it: inside a transaction it rolls back, but outside one the
    /// row keeps the new state (the caller gets [`LifecycleError::DirectStateWrite`]) until the
    /// next transition adopts it.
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

tokio::task_local! {
    // Set only while `allow_direct_writes`' own future is polled: sibling futures of the same
    // request don't see it, jobs don't inherit it (hidden context would carry it), and a dropped
    // future can't leave it set.
    static DIRECT_WRITES: ();
}

/// Whether [`allow_direct_writes`] is running in the current task, around the current poll.
#[must_use]
pub fn direct_writes_allowed() -> bool {
    DIRECT_WRITES.try_with(|()| ()).is_ok()
}

/// Runs `work` with direct writes of lifecycle columns allowed (seeders, imports): the next
/// write is adopted into the history instead of refused. Scoped to `work` itself: concurrent
/// futures, spawned tasks and dispatched jobs stay strict, and dropping `work` ends the scope.
pub async fn allow_direct_writes<F: Future>(work: F) -> F::Output {
    DIRECT_WRITES.scope((), work).await
}

tokio::task_local! {
    // The (subject type, key, lifecycle) triples the engine is writing right now: their handlers,
    // hooks and compensations may save the subject, and those saves are the engine's own, not a
    // host write to adopt (PHP `WriteGuard::engine`). Scoped like `DIRECT_WRITES`.
    static ENGINE_WRITES: Vec<(&'static str, crate::keys::SubjectKey, String)>;
}

/// Runs `work` as the engine's own write of `lifecycle` on the subject.
pub(crate) async fn engine_writes<F: Future>(
    morph: &'static str,
    id: crate::keys::SubjectKey,
    lifecycle: &str,
    work: F,
) -> F::Output {
    let mut scope = ENGINE_WRITES.try_with(Clone::clone).unwrap_or_default();
    scope.push((morph, id, lifecycle.to_owned()));
    ENGINE_WRITES.scope(scope, work).await
}

/// Whether the engine is writing `lifecycle` on the subject in the current task.
pub(crate) fn in_engine(morph: &str, id: crate::keys::SubjectKey, lifecycle: &str) -> bool {
    ENGINE_WRITES
        .try_with(|scope| {
            scope
                .iter()
                .any(|(kind, key, name)| *kind == morph && *key == id && name == lifecycle)
        })
        .unwrap_or(false)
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
            deleted_at: <M as SoftDeletable>::DELETED_AT,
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
    pub fn describe(&self, id: SubjectKey) -> String {
        format!("{} #{id}", self.morph)
    }

    /// A reference.
    #[must_use]
    pub fn reference(&self, id: SubjectKey) -> ModelRef {
        ModelRef::new(self.morph, keys::subject_ref(&id))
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
    Ok(Arc::from(
        package_toolkit_for_rust_laravel::app::resolve::<Subjects>().await?,
    ))
}

/// The entry of a reference, and its key as this build stores it ([`SubjectKey`]), in a canonical
/// spelling only ("5", never "05", "+5" or " 5", so one row answers to one key).
pub(crate) async fn resolve(reference: &ModelRef) -> Result<(Arc<SubjectEntry>, SubjectKey), LifecycleError> {
    let entry = subjects().await?.get(&reference.kind)?;
    let Some(id) = keys::subject(&reference.id) else {
        return Err(LifecycleError::usage(format!(
            "Only {} subject keys are supported, [{}] given.",
            keys::described(keys::subject_key_type()),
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
    /// Text (also SQLite dates and JSON, PostgreSQL uuids and times).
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
    /// A non-NULL value of a column type the engine can't read (its database type name):
    /// snapshots and quota scopes refuse it rather than mistake it for NULL.
    Unsupported(String),
}

/// What a column holds, as far as binding a value back to it needs to know: PostgreSQL refuses
/// a text bind for a `numeric`, `date`, `time`, `uuid` or timestamp column, where PHP's untyped
/// PDO binds work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Kind {
    #[default]
    Text,
    Instant,
    Date,
    Time,
    Decimal,
    Uuid,
    Json,
}

impl Kind {
    /// The kind a decoded value shows (SQLite and MySQL, which name no type for NULL).
    const fn of(cell: &Cell) -> Self {
        match cell {
            Cell::Instant(_) | Cell::Civil(_) => Self::Instant,
            Cell::Date(_) => Self::Date,
            Cell::Decimal(_) => Self::Decimal,
            Cell::Json(_) => Self::Json,
            _ => Self::Text,
        }
    }
}

impl Cell {
    fn read(row: &Row, index: usize, column: &str) -> (Self, Kind) {
        match column_type(column) {
            Some((Driver::Postgres, type_name)) => return Self::read_postgres(row, index, &type_name),
            Some((_, type_name)) => {
                if let Some(read) = Self::read_mysql(row, index, &type_name) {
                    return read;
                }
            }
            None => {}
        }
        let cell = Self::read_any(row, index);
        let kind = Kind::of(&cell);
        (cell, kind)
    }

    fn read_any(row: &Row, index: usize) -> Self {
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
            Time => |time: Time| Self::Text(time.to_string()),
            Value => Self::Json,
            Decimal => Self::Decimal,
        );
        Self::Unsupported("unknown".to_owned())
    }

    /// MySQL: a `DATE` reads as a date and a `DECIMAL` as a decimal, as PHP's PDO hands back their
    /// stored text (both would also read as a timestamp / a float). `None` for the other types.
    fn read_mysql(row: &Row, index: usize, type_name: &str) -> Option<(Self, Kind)> {
        let (cell, kind) = match type_name {
            "DECIMAL" => (Self::get(row, index, Self::Decimal), Kind::Decimal),
            "DATE" => (Self::get(row, index, Self::Date), Kind::Date),
            _ => return None,
        };
        cell.map(|cell| (cell, kind))
    }

    /// A column as `T`, `None` when it doesn't decode as one.
    fn get<T: laravel::db::Decode>(row: &Row, index: usize, make: impl FnOnce(T) -> Self) -> Option<Self> {
        row.try_get::<Option<T>>(index)
            .ok()
            .map(|value| value.map_or(Self::Null, make))
    }

    /// PostgreSQL names the column's type even for NULL, so the kind never depends on the value.
    fn read_postgres(row: &Row, index: usize, type_name: &str) -> (Self, Kind) {
        let (cell, kind) = match type_name {
            "BOOL" => (Self::get(row, index, Self::Bool), Kind::Text),
            "INT2" | "INT4" | "INT8" => (Self::get(row, index, Self::Int), Kind::Text),
            "FLOAT4" | "FLOAT8" => (Self::get(row, index, Self::Float), Kind::Text),
            "NUMERIC" => (Self::get(row, index, Self::Decimal), Kind::Decimal),
            "TIMESTAMPTZ" => (Self::get(row, index, Self::Instant), Kind::Instant),
            "TIMESTAMP" => (Self::get(row, index, Self::Civil), Kind::Instant),
            "DATE" => (Self::get(row, index, Self::Date), Kind::Date),
            "TIME" => (
                Self::get(row, index, |time: laravel::time::civil::Time| {
                    Self::Text(time.to_string())
                }),
                Kind::Time,
            ),
            "UUID" => (Self::get(row, index, Self::Text), Kind::Uuid),
            "JSON" | "JSONB" => (Self::get(row, index, Self::Json), Kind::Json),
            _ => (Self::get(row, index, Self::Text), Kind::Text),
        };
        (
            cell.unwrap_or_else(|| Self::Unsupported(type_name.to_lowercase())),
            kind,
        )
    }

    /// The value as JSON: dates as stored text (`Y-m-d H:i:s`), decimals as text.
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::Null | Self::Unsupported(_) => Value::Null,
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
            Self::Null | Self::Unsupported(_) => None,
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

    /// A host date attribute in UTC (PHP `GuardPipeline::toUtc`): NULL is none, a date column or
    /// a `Y-m-d[ H:i:s]`/RFC 3339 text is the instant, anything else fails, never "no date".
    pub(crate) fn to_utc(&self, attribute: &str) -> Result<Option<Timestamp>, LifecycleError> {
        let given = match self {
            Self::Null => return Ok(None),
            Self::Instant(_) | Self::Civil(_) | Self::Date(_) => return Ok(self.as_instant()),
            Self::Text(text) => match crate::time::parse(text) {
                Some(instant) => return Ok(Some(instant)),
                None => "string",
            },
            Self::Decimal(_) => "string",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Bool(_) => "bool",
            Self::Json(_) | Self::Unsupported(_) => "array",
        };
        Err(LifecycleError::usage(format!(
            "The attribute [{attribute}] must hold a date, {given} given."
        )))
    }

    /// A JSON value written to a column of `kind`, as the cell the row now holds.
    fn from_json(value: &Value, kind: Kind) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Number(number) => number
                .as_i64()
                .map_or_else(|| Self::Float(number.as_f64().unwrap_or_default()), Self::Int),
            Value::String(text) if kind == Kind::Instant => {
                crate::time::parse(text).map_or_else(|| Self::Text(text.clone()), Self::Instant)
            }
            Value::String(text) => Self::Text(text.clone()),
            other => Self::Json(other.clone()),
        }
    }
}

/// The declared type of each column of the table a [`read`] reads, from the database catalog:
/// a `Row` names no column type, and [`RawRow::from_row`] can't ask the database.
#[derive(Debug, Clone)]
struct ColumnTypes {
    driver: Driver,
    types: HashMap<String, String>,
}

tokio::task_local! {
    static COLUMN_TYPES: ColumnTypes;
}

/// The driver and the upper-case declared type of a column being read (`INT8`, `TIMESTAMPTZ`,
/// a domain's base type on PostgreSQL; `DECIMAL`, `DATE` on MySQL), `None` on SQLite.
fn column_type(column: &str) -> Option<(Driver, String)> {
    COLUMN_TYPES
        .try_with(|types| types.types.get(column).map(|kind| (types.driver, kind.clone())))
        .ok()
        .flatten()
}

/// Every declared column type of `table`: PostgreSQL decodes by type (an integral `numeric`
/// reads as an integer, a NULL has no value to try), and MySQL's binary protocol sends a `DATE`
/// like a `DATETIME` and a `DECIMAL` like text. `None` on SQLite, whose values carry their type.
async fn column_types(table: &str) -> Result<Option<ColumnTypes>, LifecycleError> {
    let driver = db::default_connection()?.driver();
    let rows: Vec<(String, String)> = match driver {
        Driver::Postgres => {
            db::query!(
                "select a.attname::text, upper(coalesce(base.typname, kind.typname)::text) \
                 from pg_attribute a \
                 join pg_type kind on kind.oid = a.atttypid \
                 left join pg_type base on base.oid = kind.typbasetype and kind.typtype = 'd' \
                 where a.attrelid = to_regclass({table}::text) and a.attnum > 0 and not a.attisdropped"
            )
            .select_as()
            .await?
        }
        Driver::MySql | Driver::MariaDb => {
            db::query!(
                "select column_name, upper(data_type) from information_schema.columns \
                 where table_schema = database() and table_name = {table}"
            )
            .select_as()
            .await?
        }
        Driver::Sqlite => return Ok(None),
    };
    Ok(Some(ColumnTypes {
        driver,
        types: rows.into_iter().collect(),
    }))
}

/// A host row: every column, in the order the database returned them, with its kind.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RawRow {
    columns: Vec<(String, Cell, Kind)>,
}

impl FromRow for RawRow {
    fn from_row(row: &Row) -> laravel::Result<Self> {
        let names: Vec<String> = row.column_names().into_iter().map(ToOwned::to_owned).collect();
        Ok(Self {
            columns: names
                .into_iter()
                .enumerate()
                .map(|(index, name)| {
                    let (cell, kind) = Cell::read(row, index, &name);
                    (name, cell, kind)
                })
                .collect(),
        })
    }
}

impl RawRow {
    /// A column.
    #[must_use]
    pub fn cell(&self, column: &str) -> Option<&Cell> {
        self.columns
            .iter()
            .find(|(name, _, _)| name == column)
            .map(|(_, cell, _)| cell)
    }

    /// What a column holds (text when the row has no such column).
    pub(crate) fn kind(&self, column: &str) -> Kind {
        self.columns
            .iter()
            .find(|(name, _, _)| name == column)
            .map_or_default(|(_, _, kind)| *kind)
    }

    /// Replaces a column's value after a write, keeping its kind.
    pub(crate) fn set(&mut self, column: &str, value: &Value) {
        if let Some((_, cell, kind)) = self.columns.iter_mut().find(|(name, _, _)| name == column) {
            *cell = Cell::from_json(value, *kind);
        } else {
            self.columns
                .push((column.to_owned(), Cell::from_json(value, Kind::Text), Kind::Text));
        }
    }

    /// The row as the context guards see.
    #[must_use]
    pub fn subject(&self, entry: &SubjectEntry, id: SubjectKey) -> Subject {
        let attributes: Map<String, Value> = self
            .columns
            .iter()
            .map(|(name, cell, _)| (name.clone(), cell.to_json()))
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

    /// A column as JSON for a snapshot or a quota scope: refuses a type the engine can't read,
    /// which would otherwise be stored (and restored) as NULL.
    pub(crate) fn stored(&self, column: &str) -> Result<Value, LifecycleError> {
        match self.cell(column) {
            Some(Cell::Unsupported(type_name)) => Err(LifecycleError::usage(format!(
                "The column [{column}] has the type [{type_name}], which the lifecycle engine can't read: it can't be snapshotted or scope a quota."
            ))),
            cell => Ok(cell.map_or(Value::Null, Cell::to_json)),
        }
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
pub(crate) async fn read(entry: &SubjectEntry, id: SubjectKey, lock: bool) -> Result<Option<RawRow>, LifecycleError> {
    let query = db::table(entry.table).filter(col(entry.key).eq(id));
    let query = if lock { query.lock_for_update() } else { query };
    if let Some(types) = column_types(entry.table).await? {
        return Ok(COLUMN_TYPES.scope(types, query.first::<RawRow>()).await?);
    }
    Ok(query.first::<RawRow>().await?)
}

/// A JSON value as an expression typed for a column of `kind`: an untyped SQL `null`
/// (PostgreSQL refuses a text-typed NULL in a timestamp column), and text parsed into the
/// column's type, as PHP's untyped PDO binds let the database do.
pub(crate) fn typed(value: &Value, kind: Kind) -> Expr {
    match value {
        Value::Null => Option::<Expr>::None.into_expr(),
        Value::Bool(flag) => flag.into_expr(),
        Value::Number(number) => match number.as_i64() {
            Some(int) => int.into_expr(),
            None => number.as_f64().unwrap_or_default().into_expr(),
        },
        Value::String(text) => typed_text(text, kind),
        other => other.clone().into_expr(),
    }
}

fn typed_text(text: &str, kind: Kind) -> Expr {
    let parsed = match kind {
        Kind::Text => None,
        Kind::Instant => crate::time::parse(text).map(IntoExpr::into_expr),
        Kind::Date => Date::strptime("%Y-%m-%d", text.trim()).ok().map(IntoExpr::into_expr),
        Kind::Time => text.trim().parse::<Time>().ok().map(IntoExpr::into_expr),
        Kind::Decimal => text.trim().parse::<Decimal>().ok().map(IntoExpr::into_expr),
        Kind::Uuid => text.trim().parse::<Uuid>().ok().map(IntoExpr::into_expr),
        Kind::Json => Some(Value::String(text.to_owned()).into_expr()),
    };
    parsed.unwrap_or_else(|| text.to_owned().into_expr())
}

/// A JSON value bound to `column`, typed for the column's `kind`.
pub(crate) fn bind(values: Values, column: &str, value: &Value, kind: Kind) -> Values {
    values.set(column, typed(value, kind))
}

/// The work [`RestoresSubjectContext::within`] runs inside a subject's context.
pub type SubjectWork<'a> = std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Runs the package's work on a subject inside its tenant context (the PHP
/// `RestoresSubjectContext`). With the `teams` feature, a subject teams-for-rust-laravel
/// registers as team-scoped runs as its own team by default. Bind yours with
/// `app.instance_as(Arc::new(MyContext) as Arc<dyn RestoresSubjectContext>)`.
///
/// The engine calls [`within`](Self::within), which by default is `enter`, the work, then
/// `leave`. A context that lives in shared request state can't keep concurrent futures apart
/// that way: override `within` to scope the work instead (the teams bridge runs it under
/// `teams_for_rust_laravel::run_as`, so the subject's team is the work's own and never seen by
/// other futures of the request, nor carried by jobs they dispatch).
#[async_trait]
pub trait RestoresSubjectContext: Send + Sync {
    /// Enters the subject's context before the package acts on it outside the caller's own
    /// context (due schedules, warnings, retries, adoption).
    ///
    /// # Errors
    ///
    /// [`LifecycleError::SubjectContextUnavailable`] when the tenant is gone: the work is skipped.
    async fn enter(&self, subject: &Subject) -> Result<(), LifecycleError>;

    /// Leaves it again after the work, also when the work failed. It doesn't run when
    /// [`enter`](Self::enter) failed (the work didn't run either).
    async fn leave(&self, _subject: &Subject) {}

    /// Runs `work` inside the subject's context: [`enter`](Self::enter), the work,
    /// [`leave`](Self::leave). The work must run exactly once on `Ok`.
    ///
    /// # Errors
    ///
    /// As [`enter`](Self::enter): the work is then not run.
    async fn within(&self, subject: &Subject, work: SubjectWork<'_>) -> Result<(), LifecycleError> {
        self.enter(subject).await?;
        work.await;
        self.leave(subject).await;
        Ok(())
    }
}

/// Runs `work` on `subject` inside `context` (through [`RestoresSubjectContext::within`]).
pub(crate) async fn within<T: Send>(
    context: &dyn RestoresSubjectContext,
    subject: &Subject,
    work: impl Future<Output = Result<T, LifecycleError>> + Send,
) -> Result<T, LifecycleError> {
    let mut outcome = None;
    let slot = &mut outcome;
    context
        .within(
            subject,
            Box::pin(async move {
                *slot = Some(work.await);
            }),
        )
        .await?;
    outcome.unwrap_or_else(|| {
        Err(LifecycleError::usage(
            "The subject context hook returned without running the work.",
        ))
    })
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
