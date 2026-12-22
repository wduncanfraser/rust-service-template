# Developer tasks. The Rust toolchain is pinned in rust-toolchain.toml; code-generation tools and cargo-deny
# are pinned in tools/Cargo.toml and installed into .tools/ on first use.

.PHONY: build test test-integration test-all lint lint-fix deny generate generate-api generate-db \
	contracts-lint contracts-build run

build: ## Compile the workspace
	cargo build --workspace --all-targets

test: ## Unit tests
	cargo test --workspace --lib --bins

test-integration: ## Integration tests (Docker required: Postgres via Testcontainers)
	cargo test --test integration

test-all: test test-integration

lint: ## Formatting and static analysis
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

lint-fix: ## Format, and apply clippy's suggested fixes
	cargo fmt --all
	cargo clippy --workspace --all-targets --fix --allow-dirty -- -D warnings

# Which cargo-deny checks `make deny` runs; all by default. CI runs advisories in a job of their own.
DENY_CHECKS ?= advisories bans licenses sources

deny: ## Dependency checks: advisories, licences, banned crates, sources (deny.toml)
	"$$(scripts/install-tool.sh cargo-deny cargo-deny --locked)" check $(DENY_CHECKS)

generate: generate-api generate-db ## Regenerate all generated code

generate-api: ## Regenerate api/src/generated from api/openapi/todo.yaml
	scripts/generate-api.sh

generate-db: ## Regenerate .sqlx/ (needs a migrated database: docker compose up db dbmate)
	scripts/prepare-queries.sh

contracts-lint: ## Lint the OpenAPI contracts (Docker)
	./contracts/lint.sh

contracts-build: ## Bundle contracts/ into api/openapi/todo.yaml (Docker)
	./contracts/build.sh

run: ## Run the server locally
	cargo run
