//! Every journey in the catalog, run against the real app, headless, in its own world.
//!
//! One test per journey, so a failure names the workflow that broke. A run that holds writes
//! its proof (a screenshot and element tree at every mark) to `target/proof/NAME/`.

use gxm_journeys::{catalog, proof_dir, run, write_proof};
use gxm_world::World;

fn journey(name: &str) {
    let j = catalog::find(name).unwrap_or_else(|| panic!("no journey named {name:?}"));
    let world = World::new();
    (j.world)(&world);
    let recording = run(&j, &world).unwrap_or_else(|f| panic!("{f}"));
    write_proof(&recording, &proof_dir().join(name)).unwrap_or_else(|e| panic!("{name}'s proof: {e}"));
}

#[test]
fn get_started() {
    journey("get_started");
}

#[test]
fn sign_in() {
    journey("sign_in");
}

#[test]
fn work_queue() {
    journey("work_queue");
}

#[test]
fn resolve_conflicts() {
    journey("resolve_conflicts");
}

#[test]
fn first_look() {
    journey("first_look");
}

/// Every journey in the catalog has a test above.
#[test]
fn push_and_pull() {
    journey("push_and_pull");
}

#[test]
fn shape_history() {
    journey("shape_history");
}

#[test]
fn review_pull_request() {
    journey("review_pull_request");
}

#[test]
fn merge_pull_request() {
    journey("merge_pull_request");
}

#[test]
fn tag_a_release() {
    journey("tag_a_release");
}

#[test]
fn repository_settings() {
    journey("repository_settings");
}

#[test]
fn settings_without_admin() {
    journey("settings_without_admin");
}

#[test]
fn update_app() {
    journey("update_app");
}

#[test]
fn agents_settings() {
    journey("agents_settings");
}

#[test]
fn every_journey_is_tested() {
    let tested = include_str!("journeys.rs");
    for j in catalog::all() {
        assert!(tested.contains(&format!("fn {}()", j.name)), "journey {:?} has no test in tests/journeys.rs", j.name);
    }
}

#[test]
fn agent_conversation() {
    journey("agent_conversation");
}
