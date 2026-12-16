//! The two key axes of the PHP twin, each chosen at build time because a model's field types
//! can't follow runtime config:
//!
//! - `lifecycle.key_type` (`LIFECYCLE_KEY_TYPE`): the subjects' `subject_id` columns
//!   (`lifecycle_states`, `lifecycle_schedules`, `lifecycle_transitions`). The `uuid-keys` /
//!   `ulid-keys` feature.
//! - `lifecycle.actor_key_type` (`LIFECYCLE_ACTOR_KEY_TYPE`): the actors' `frozen_by_id`,
//!   `scheduled_by_id` and `actor_id` columns. The `uuid-actor-keys` / `ulid-actor-keys` feature.

use package_toolkit_for_rust_laravel::reference::RefKey;

#[cfg(all(feature = "ulid-keys", feature = "uuid-keys"))]
compile_error!("enable one of the `ulid-keys` and `uuid-keys` features, not both");

#[cfg(all(feature = "ulid-actor-keys", feature = "uuid-actor-keys"))]
compile_error!("enable one of the `ulid-actor-keys` and `uuid-actor-keys` features, not both");

/// A subject's key as the `subject_id` columns store it: an integer, or a ULID / UUID with the
/// `ulid-keys` / `uuid-keys` feature (`LIFECYCLE_KEY_TYPE`).
#[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
pub type SubjectKey = i64;
/// A subject's key (the `ulid-keys` feature): bound, stored and printed lower case, as PHP's
/// `HasUlids` writes it.
#[cfg(feature = "ulid-keys")]
pub type SubjectKey = package_toolkit_for_rust_laravel::ulid::LowerUlid;
/// A subject's key (the `uuid-keys` feature).
#[cfg(feature = "uuid-keys")]
pub type SubjectKey = laravel::str::Uuid;

/// An actor's key as the `*_by_id` / `actor_id` columns store it: an integer, or a ULID / UUID
/// with the `ulid-actor-keys` / `uuid-actor-keys` feature (`LIFECYCLE_ACTOR_KEY_TYPE`).
#[cfg(not(any(feature = "ulid-actor-keys", feature = "uuid-actor-keys")))]
pub type ActorKey = i64;
/// An actor's key (the `ulid-actor-keys` feature): bound, stored and printed lower case, as PHP's
/// `HasUlids` writes it.
#[cfg(feature = "ulid-actor-keys")]
pub type ActorKey = package_toolkit_for_rust_laravel::ulid::LowerUlid;
/// An actor's key (the `uuid-actor-keys` feature).
#[cfg(feature = "uuid-actor-keys")]
pub type ActorKey = laravel::str::Uuid;

/// The subject key type this build stores (`bigint`, `ulid` or `uuid`): what
/// `LIFECYCLE_KEY_TYPE` must say.
#[must_use]
pub const fn subject_key_type() -> &'static str {
    if cfg!(feature = "ulid-keys") {
        "ulid"
    } else if cfg!(feature = "uuid-keys") {
        "uuid"
    } else {
        "bigint"
    }
}

/// The actor key type this build stores (`bigint`, `ulid` or `uuid`): what
/// `LIFECYCLE_ACTOR_KEY_TYPE` must say.
#[must_use]
pub const fn actor_key_type() -> &'static str {
    if cfg!(feature = "ulid-actor-keys") {
        "ulid"
    } else if cfg!(feature = "uuid-actor-keys") {
        "uuid"
    } else {
        "bigint"
    }
}

/// A key type in an error message: `integer`, `ULID` or `UUID`.
pub(crate) const fn described(key_type: &str) -> &'static str {
    match key_type.as_bytes() {
        b"ulid" => "ULID",
        b"uuid" => "UUID",
        _ => "integer",
    }
}

/// The longest key of a type (the PHP `ValidateCommand::keyLength`): 20 digits, a 26-character
/// ULID or a 36-character UUID.
pub(crate) const fn key_length(key_type: &str) -> usize {
    match key_type.as_bytes() {
        b"ulid" => 26,
        b"uuid" => 36,
        _ => 20,
    }
}

/// `key` as a key of type `K` (`key_type` names it), only in a canonical spelling, so one model
/// never answers to many: an integer as `5` or `"5"` (never `"05"`, `"+5"` or `" 5"`), a UUID in
/// its lowercase hyphenated form, a ULID all lower case (as it is stored, PHP's `HasUlids`
/// spelling) or all upper case, never mixed.
fn parse<K: std::str::FromStr + ToString>(key: &RefKey, key_type: &str) -> Option<K> {
    let text = match key {
        _ if key_type == "bigint" => key.as_int()?.to_string(),
        RefKey::String(text) => text.clone(),
        RefKey::Int(_) => return None,
    };
    if key_type == "ulid" && text != text.to_ascii_uppercase() && text != text.to_ascii_lowercase() {
        return None;
    }
    let parsed: K = text.parse().ok()?;
    let printed = parsed.to_string();
    let canonical = if key_type == "ulid" {
        printed.eq_ignore_ascii_case(&text)
    } else {
        printed == text
    };
    canonical.then_some(parsed)
}

/// A subject key for a factory row: a random integer, UUID (v7) or ULID.
pub(crate) fn fake_subject(fake: &mut laravel::model::Faker) -> SubjectKey {
    #[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
    {
        fake.number(1_i64..=1_000_000)
    }
    #[cfg(feature = "uuid-keys")]
    {
        let _ = fake;
        laravel::str::uuid7()
    }
    #[cfg(feature = "ulid-keys")]
    {
        let _ = fake;
        SubjectKey::generate()
    }
}

/// `key` as this build's subject key, canonical spelling only.
pub(crate) fn subject(key: &RefKey) -> Option<SubjectKey> {
    parse(key, subject_key_type())
}

/// `key` as this build's actor key, canonical spelling only.
pub(crate) fn actor(key: &RefKey) -> Option<ActorKey> {
    parse(key, actor_key_type())
}

/// The all-zero key of `key_type` (`0`, the nil UUID, the all-zero ULID): a test value, since a
/// `LowerUlid` has no `Default`.
#[cfg(test)]
pub(crate) fn zero<K: std::str::FromStr>(key_type: &str) -> K {
    let text = match key_type {
        "ulid" => "0".repeat(26),
        "uuid" => "00000000-0000-0000-0000-000000000000".to_owned(),
        _ => "0".to_owned(),
    };
    match text.parse() {
        Ok(key) => key,
        Err(_) => unreachable!("the zero key of [{key_type}] parses"),
    }
}

/// A stored key as the reference key a model carries: an integer key as an integer, a string key
/// as its text.
#[allow(clippy::trivially_copy_pass_by_ref)]
pub(crate) fn to_ref<K: ToString>(id: &K, key_type: &str) -> RefKey {
    let text = id.to_string();
    match key_type {
        "bigint" => text.parse().map_or(RefKey::String(text), RefKey::Int),
        _ => RefKey::String(text),
    }
}

/// A stored subject key as a reference key.
#[allow(clippy::trivially_copy_pass_by_ref)] // `Copy` only under the default (integer) build
pub(crate) fn subject_ref(id: &SubjectKey) -> RefKey {
    to_ref(id, subject_key_type())
}

/// A stored actor key as a reference key.
#[allow(clippy::trivially_copy_pass_by_ref)] // `Copy` only under the default (integer) build
pub(crate) fn actor_ref(id: &ActorKey) -> RefKey {
    to_ref(id, actor_key_type())
}

/// The `subject_type` + `subject_id` pair (indexed together), its id typed as [`SubjectKey`].
pub(crate) fn subject_morphs(table: &mut laravel::db::schema::Blueprint) {
    #[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
    table.morphs("subject");
    #[cfg(feature = "uuid-keys")]
    table.uuid_morphs("subject");
    #[cfg(feature = "ulid-keys")]
    table.ulid_morphs("subject");
}

/// A nullable actor pair (`{name}_type` + `{name}_id`, indexed together), its id typed as
/// [`ActorKey`].
pub(crate) fn actor_morphs(table: &mut laravel::db::schema::Blueprint, name: &str) {
    #[cfg(not(any(feature = "ulid-actor-keys", feature = "uuid-actor-keys")))]
    table.nullable_morphs(name);
    #[cfg(feature = "uuid-actor-keys")]
    table.nullable_uuid_morphs(name);
    #[cfg(feature = "ulid-actor-keys")]
    table.nullable_ulid_morphs(name);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_keys_are_canonical() {
        assert_eq!(parse::<i64>(&RefKey::Int(7), "bigint"), Some(7));
        assert_eq!(parse::<i64>(&RefKey::String("7".into()), "bigint"), Some(7));
        for spelling in ["05", "+5", " 5", "-5", "abc", "9223372036854775808"] {
            assert_eq!(
                parse::<i64>(&RefKey::String(spelling.into()), "bigint"),
                None,
                "{spelling}"
            );
        }
        assert_eq!(to_ref(&9_i64, "bigint"), RefKey::Int(9));
        assert_eq!((described("bigint"), key_length("bigint")), ("integer", 20));
    }

    #[test]
    fn uuid_keys_are_canonical() {
        let spelled = "0193b6a2-6f1e-7c3a-9d2b-4c5e6f708192";
        let parsed = parse::<laravel::str::Uuid>(&RefKey::String(spelled.into()), "uuid");
        assert_eq!(parsed.map(|id| id.to_string()).as_deref(), Some(spelled));
        assert_eq!(
            parse::<laravel::str::Uuid>(&RefKey::String(spelled.to_uppercase()), "uuid"),
            None
        );
        assert_eq!(parse::<laravel::str::Uuid>(&RefKey::Int(5), "uuid"), None);
        assert_eq!(
            parsed.map(|id| to_ref(&id, "uuid")),
            Some(RefKey::String(spelled.into()))
        );
        assert_eq!((described("uuid"), key_length("uuid")), ("UUID", 36));
    }

    #[test]
    fn ulid_keys_are_canonical() {
        use package_toolkit_for_rust_laravel::ulid::LowerUlid;

        let spelled = "01HZY3M5Q8V2N4K6R9T0W1X2Y3";
        let parsed = parse::<LowerUlid>(&RefKey::String(spelled.into()), "ulid");
        assert_eq!(
            parsed.map(|id| id.to_string()),
            Some(spelled.to_lowercase()),
            "printed lower case"
        );
        assert_eq!(
            parse::<LowerUlid>(&RefKey::String(spelled.to_lowercase()), "ulid"),
            parsed
        );
        assert_eq!(
            parse::<LowerUlid>(&RefKey::String("01HZY3M5Q8V2N4K6R9T0W1x2y3".into()), "ulid"),
            None
        );
        assert_eq!(parse::<LowerUlid>(&RefKey::Int(5), "ulid"), None);
        assert_eq!((described("ulid"), key_length("ulid")), ("ULID", 26));
    }

    #[test]
    fn the_build_names_its_types() {
        assert_eq!(subject(&subject_ref(&first_subject())), Some(first_subject()));
        assert!(["bigint", "uuid", "ulid"].contains(&subject_key_type()));
        assert!(["bigint", "uuid", "ulid"].contains(&actor_key_type()));
        let _ = actor_ref;
    }

    fn first_subject() -> SubjectKey {
        zero(subject_key_type())
    }
}
