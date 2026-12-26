//! Integration tests against real containers (Docker required).
//!
//! A custom runner (libtest-mimic) instead of the default harness: the default harness has no hook
//! that runs once around all tests, and testcontainers removes a container only when its handle is
//! dropped, which never happens to a `static`. Here `main` starts the containers, runs every test in
//! parallel, then removes them. Filtering and output work like `cargo test`.
//!
//! Each test gets its own database, cloned from a migrated template, so tests don't share rows. They share one
//! OpenFGA store and one Valkey, so they use fresh ids and users.

mod authn_api;
mod authorization;
mod conditional;
mod database;
mod http_support;
mod idempotency;
mod jobs;
mod observability;
mod support;
mod todo_api;
mod todo_list_api;
mod todo_list_repository;
mod todo_list_service;
mod todo_repository;
mod todo_service;

use std::process::ExitCode;
use std::sync::Arc;

use libtest_mimic::{Arguments, Trial};
use support::{Test, TestEnv};

fn all_tests() -> Vec<Test> {
    [
        authn_api::tests(),
        authorization::tests(),
        conditional::tests(),
        database::tests(),
        idempotency::tests(),
        jobs::tests(),
        observability::tests(),
        todo_api::tests(),
        todo_list_api::tests(),
        todo_list_repository::tests(),
        todo_list_service::tests(),
        todo_repository::tests(),
        todo_service::tests(),
    ]
    .concat()
}

fn main() -> ExitCode {
    observability::install_interest_floor();
    let args = Arguments::from_args();
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    // Listing tests (`--list`) needs no containers.
    let env = (!args.list).then(|| Arc::new(runtime.block_on(TestEnv::start())));

    let trials = all_tests()
        .into_iter()
        .map(|(name, test)| {
            let env = env.clone();
            let handle = runtime.handle().clone();
            Trial::test(name, move || {
                let env = env.expect("containers are started unless listing");
                handle.block_on(async move { test(env.context().await).await });
                Ok(())
            })
        })
        .collect();
    let conclusion = libtest_mimic::run(&args, trials);

    if let Some(env) = env {
        let env = Arc::into_inner(env).expect("every test has finished");
        runtime.block_on(env.stop());
    }
    if conclusion.has_failed() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
