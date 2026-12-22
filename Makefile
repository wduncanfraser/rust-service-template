# Developer tasks. The Rust toolchain is pinned in rust-toolchain.toml; code-generation tools, cargo-deny and
# cargo-llvm-cov are pinned in tools/Cargo.toml and installed into .tools/ on first use.

.PHONY: build test test-integration test-all cover lint lint-fix deny generate generate-api generate-db \
	contracts-lint contracts-build run

build: ## Compile the workspace
	cargo build --workspace --all-targets

test: ## Unit tests
	cargo test --workspace --lib --bins

test-integration: ## Integration tests (Docker required: Postgres, Valkey and OpenFGA via Testcontainers)
	cargo test --test integration

test-all: test test-integration

# Coverage leaves out the generated API code (and, by default, the tests themselves).
COVER_IGNORE = --ignore-filename-regex 'api/src/generated'

cover: ## Unit + integration tests with coverage: a summary, and target/codecov.json (Docker required)
	rustup component add llvm-tools
	"$$(scripts/install-tool.sh cargo-llvm-cov cargo-llvm-cov --locked)" llvm-cov --workspace --no-report
	"$$(scripts/install-tool.sh cargo-llvm-cov cargo-llvm-cov --locked)" llvm-cov report $(COVER_IGNORE) \
		--codecov --output-path target/codecov.json
	"$$(scripts/install-tool.sh cargo-llvm-cov cargo-llvm-cov --locked)" llvm-cov report $(COVER_IGNORE) --summary-only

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
