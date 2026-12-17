<!-- roundly-hero:start -->
<p align="center">
  <a href="https://roundly-consulting.com/open-source/docs/lifecycle-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=lifecycle-for-rust-laravel">
    <img src="https://raw.githubusercontent.com/roundly-consulting/lifecycle-for-rust-laravel/main/art/hero.png" alt="Lifecycle for Rust Laravel — Roundly open source" width="100%">
  </a>
</p>
<!-- roundly-hero:end -->

<!-- roundly-badges:start -->
<p align="center">
  <a href="https://crates.io/crates/lifecycle-for-rust-laravel"><img src="https://img.shields.io/crates/v/lifecycle-for-rust-laravel?style=flat-square&label=release" alt="Latest release"></a>
  <a href="https://docs.rs/lifecycle-for-rust-laravel"><img src="https://img.shields.io/docsrs/lifecycle-for-rust-laravel?style=flat-square&label=docs.rs" alt="docs.rs"></a>
  <a href="https://github.com/roundly-consulting/lifecycle-for-rust-laravel/actions/workflows/run-tests.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/lifecycle-for-rust-laravel/run-tests.yml?branch=main&style=flat-square&label=tests" alt="Tests"></a>
  <a href="https://github.com/roundly-consulting/lifecycle-for-rust-laravel/actions/workflows/lint.yml"><img src="https://img.shields.io/github/actions/workflow/status/roundly-consulting/lifecycle-for-rust-laravel/lint.yml?branch=main&style=flat-square&label=lint" alt="Lint"></a>
  <a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/donate-support%20our%20open%20source-F24E29?style=flat-square&logo=stripe&logoColor=white" alt="Donate"></a>
  <a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/patreon-become%20a%20patron-F96854?style=flat-square&logo=patreon&logoColor=white" alt="Patreon"></a>
  <a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=lifecycle-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=flat-square&logo=bitcoin&logoColor=white" alt="Crypto"></a>
</p>
<!-- roundly-badges:end -->

# Lifecycle for Rust Laravel

State machines for your models: declared states and transitions with guards, quotas, expiries,
scheduled transitions, rollback and a full audit history. The Rust twin of
[lifecycle-for-laravel](https://github.com/roundly-consulting/lifecycle-for-laravel), on the same
tables and wire formats.

## Installation

Requires Rust 1.99 and Laravel Rust 0.4.

```bash
cargo add lifecycle-for-rust-laravel
cargo add enums-for-rust-laravel             # enum states: #[derive(Helpers)]
```

Your app's own `laravel-rust` driver feature (`database-postgres`, `database-mysql` or
`database-sqlite`) completes the build; the crate's driver features are for its standalone builds,
tests and docs.rs only. For multi-tenant subjects on teams, switch on the `teams` feature in
`Cargo.toml`:

```toml
[dependencies]
lifecycle-for-rust-laravel = { version = "0.2", features = ["teams"] }
```

Subjects keyed by UUID or ULID take the `uuid-keys` / `ulid-keys` feature (`LIFECYCLE_KEY_TYPE`),
actors the `uuid-actor-keys` / `ulid-actor-keys` feature (`LIFECYCLE_ACTOR_KEY_TYPE`).

## Usage

Define the lifecycle once, attach it to the model and register the model with the provider:

```rust
use lifecycle_for_rust_laravel::{
    Definition, LifecycleBuilder, LifecycleServiceProvider, LifecycleSubject, Lifecycles, SoftDeletable,
    lifecycle_of,
};

pub struct ListingLifecycle;

impl Definition for ListingLifecycle {
    fn define(&self, lifecycle: &mut LifecycleBuilder) {
        lifecycle.states(["draft", "active", "closed", "expired"]).initial("draft");

        lifecycle.state("active")
            .ttl("30 days").expires_via("expire")
            .quota(5, ["user_id"]);                 // at most 5 active listings per user

        lifecycle.transition("publish").from(["draft"]).to("active")
            .authorize(async |context| context.actor.is_some());
        lifecycle.transition("close").from(["active"]).to("closed").requires_reason();
        lifecycle.transition("expire").from(["active"]).to("expired").system_only();
    }
}

impl SoftDeletable for Listing {}                   // or name its `deleted_at` column

impl LifecycleSubject for Listing {
    fn lifecycles(lifecycles: &mut Lifecycles) {
        lifecycles.attach("status", &ListingLifecycle);
    }
}

providers.add(LifecycleServiceProvider::new().subject::<Listing>());
```

Then move it through its states:

```rust
lifecycle_of(&listing).by(&user).apply("publish").await?;          // draft → active

lifecycle_of(&listing).can("close").await?;                         // true
lifecycle_of(&listing).because("Sold elsewhere").apply("close").await?;

lifecycle_of(&listing).rollback(false).await?;                      // undo the last transition
lifecycle_of(&listing).history(10).await?;                          // who did what, when and why
```

<!-- roundly-docs:start -->
## Documentation

The full documentation (configuration, every feature and its API, and testing) lives on our
website: **[roundly-consulting.com/open-source/docs/lifecycle-for-rust-laravel](https://roundly-consulting.com/open-source/docs/lifecycle-for-rust-laravel?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=lifecycle-for-rust-laravel)**

Release notes are in [CHANGELOG.md](CHANGELOG.md). To contribute, see the
[contributing guide](https://github.com/roundly-consulting/.github/blob/main/CONTRIBUTING.md).
<!-- roundly-docs:end -->

<!-- roundly-support:start -->
## Support our work

This crate is free and open source, built and maintained by
[Roundly Consulting](https://roundly-consulting.com/open-source?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=lifecycle-for-rust-laravel).
If it saves you time, please consider supporting our open-source work — a one-time donation, a
monthly pledge on Patreon or a crypto donation helps fund maintenance, new features and new
packages.

<a href="https://donate.stripe.com/dRmeVe8FX5PF1Qd9pXcEw00"><img src="https://img.shields.io/badge/Donate-Support%20Roundly%20open%20source-F24E29?style=for-the-badge&logo=stripe&logoColor=white" alt="Donate to Roundly open source"></a>
<a href="https://www.patreon.com/cw/roundly"><img src="https://img.shields.io/badge/Patreon-Become%20a%20patron-F96854?style=for-the-badge&logo=patreon&logoColor=white" alt="Become a patron on Patreon"></a>
<a href="https://roundly-consulting.com/support-us?utm_source=github&utm_medium=readme&utm_campaign=open-source&utm_content=lifecycle-for-rust-laravel#crypto"><img src="https://img.shields.io/badge/Crypto-BTC%20%C2%B7%20ETH%20%C2%B7%20BNB%20%C2%B7%20SOL-F7931A?style=for-the-badge&logo=bitcoin&logoColor=white" alt="Donate crypto: BTC, ETH, BNB or SOL"></a>
<!-- roundly-support:end -->

## License

The MIT License (MIT). See [LICENSE.md](LICENSE.md).
