//! The crate follows the package rules.

const DIR: &str = env!("CARGO_MANIFEST_DIR");

#[test]
fn runtime_dependencies_follow_the_policy() {
    // `rsa` (D10, key generation only) arrives with the optional `teams` feature, through
    // teams → contacts → crypto.
    testing_for_rust_laravel::deps::assert_runtime_deps_allowed(DIR, &["async-trait", "rsa", "p384", "p521"]);
}

#[test]
fn the_manifest_keeps_the_package_rules() {
    testing_for_rust_laravel::manifest::assert_manifest_conforms(DIR);
}

#[test]
fn every_language_has_the_same_lines() {
    testing_for_rust_laravel::lang::assert_locales_match(DIR, &["en", "sk"]);
}

#[test]
fn the_manager_reaches_every_action() {
    testing_for_rust_laravel::api::assert_manager_reaches_every_action(DIR, 16);
}
