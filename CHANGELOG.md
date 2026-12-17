# Changelog

All notable changes to `lifecycle-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## 0.2.0 - 2026-12-17

### Changed

- Builds on Laravel Rust 0.4 (`laravel-rust = "0.4"`) and the 0.2 roundly crates (toolkit, enums,
  teams).
- **Breaking:** `SubjectKey` (the `ulid-keys` feature) and `ActorKey` (the `ulid-actor-keys`
  feature) are `laravel::str::Ulid` instead of the toolkit's removed `LowerUlid`; mint keys with
  `laravel::str::ulid()`. Keys still bind, store and print lower case, read all upper or all lower
  case, and a mixed-case spelling is still refused.

## 0.1.0 - 2026-12-16

### Added

- Lifecycle definitions: states (strings, integers or enums), transitions, labels and meta,
  validated at boot with the PHP twin's issue codes.
- Guards: actors, `authorize`, reasons, payload fields and validators, sensitive keys, deadlines,
  min dwell, seals, cooldowns, max occurrences, rate limits, quotas, freezes and custom guards.
- Transitions with history, optimistic versions, idempotency keys, stamps, snapshots, handlers
  and state hooks; rollback with windows, compensation and conflict checks.
- Expiry with grace and warnings, scheduled transitions, the sweep (inline or queued) and retries.
- Adoption of rows written without the engine, strict state writes, soft-delete pause and resume.
- `lifecycle:sweep`, `lifecycle:prune`, `lifecycle:adopt`, `lifecycle:show`, `lifecycle:validate`
  and `lifecycle:graph` (Mermaid and DOT).
- `LifecycleResource` and `TransitionRecordResource` with the PHP twin's wire shapes, a swappable
  actor renderer, the `LifecycleFake` and the tenant-context hook `RestoresSubjectContext`.
- Query scopes on a subject type (`lifecycle_scopes::<M>()`: `where_state`, `where_not_state`,
  `where_frozen`, `where_in_state_for`, `where_expired`, `where_not_expired`,
  `where_expiring_within`, `where_in_grace`) and the validation rules `ValidState` and
  `ValidTransition`.
- The `teams` feature: with teams-for-rust-laravel, a team-scoped subject is swept, retried and adopted
  inside its own team's context (the PHP twin's `TeamsSubjectContext`); a subject of a deleted team is put
  off as `context_missing`.
- The request's authenticated user as the actor of a call without `by()`: the `ActorFromAuth`
  route middleware and `LIFECYCLE_ACTOR_FROM_AUTH` (the PHP twin's `actor.from_auth`).
- `LifecycleError::to_validation_error(field)`, the PHP twin's `toValidationException()`.
- `ModelRef`, `RefKey` and `async_trait` re-exported at the crate root.
- UUID and ULID subject and actor keys (`lifecycle.key_type`, `lifecycle.actor_key_type`): the
  `uuid-keys` / `ulid-keys` and `uuid-actor-keys` / `ulid-actor-keys` features type the `subject_id`
  and actor columns (`SubjectKey`, `ActorKey`), and the boot stops when the setting names another type.

### Changed

- Builds on Laravel Rust 0.3 (`laravel-rust = "0.3"`); migrations take 0.3's `Transaction`. With teams on 0.3, a
  team-scoped subject (`ScopedToTeam`) also implements the toolkit's `SoftDeletable`.
- Host columns are read by their declared type from the database catalog (0.3's rows name no column type): on
  PostgreSQL as before, and on MySQL a `DATE` and a `DECIMAL` snapshot as PHP stores them (`2026-12-24`, `12.50`)
  and a `TIME` column is read instead of refused. A MySQL `BLOB` holding UTF-8 text is snapshotted as that text
  (only other bytes are refused), as PHP's PDO hands it back.
- ULID keys (`ulid-keys`, `ulid-actor-keys`, owner Q28): `SubjectKey` and `ActorKey` are the toolkit's `LowerUlid`,
  so `subject_id`, `actor_id`, `frozen_by_id` and `scheduled_by_id` are bound and stored lower case, as PHP's
  `HasUlids` writes them, and `lifecycle:adopt` walks a table of lower-case keys page by page. References print
  lower case and still read either case (mixed case is refused). Rows an earlier build stored upper case need a
  one-time `lower(...)` update: until then the adoption walk can skip them, or stop with "did not move past".
- Soft deletes go through the toolkit's shared `SoftDeletable` (owner Q25, re-exported as
  `lifecycle_for_rust_laravel::SoftDeletable`): `LifecycleSubject` requires it and its own `DELETED_AT` constant is
  gone. Declare the column once, `impl SoftDeletable for Listing { const DELETED_AT: Option<&'static str> =
  Some("deleted_at"); }` (or `impl SoftDeletable for Listing {}` without soft deletes), so a model that other
  crates also read as soft-deleted names it in one place. Behaviour is unchanged: as in PHP, the engine still reads
  trashed subjects, refuses to transition them and pauses their schedules.
- An actor whose key the build can't store (a non-canonical `"05"`, a key of another type) is refused
  with `InvalidUsage` instead of being recorded without its key.

### Fixed

- `lifecycle:prune` / `prune` on SQLite reports only the rows it deleted (0.3's SQLite count included the
  history rows whose `schedule_id` / `reverts_id` the delete nulled).
- A quota on a UUID or ULID subject counts its partition instead of failing with a 500 (the count decoded keys as integers).
- A handler, hook or compensation that saves the subject (e.g. its expiry column) during a transition no longer writes an extra `adopted` history row or fires `LifecycleAdopted`.
- A rollback whose compensating handler writes the lifecycle column directly is refused with `DirectStateWrite`, as a transition handler already is.
- `LifecycleFake`: a forced denial (`deny_next`) now applies only where the real engine would allow the call: `apply` checks the reason and payload first, `schedule` runs the real schedule checks first, and `available` keeps a transition's real denials; a one-shot stays armed until then.
- The history context cap (`LIFECYCLE_HISTORY_MAX_CONTEXT_BYTES`) measures the JSON as PHP's `json_encode` writes it (`\uXXXX` for non-ASCII, `\/`), so both twins refuse the same payloads.
- The 250-byte rate limiter key check (at apply and in `lifecycle:validate`) counts the cache prefix (`CACHE_PREFIX`), as PHP does.
