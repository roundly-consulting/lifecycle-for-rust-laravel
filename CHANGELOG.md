# Changelog

All notable changes to `lifecycle-for-rust-laravel` are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## Unreleased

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
