# Developer tasks. The Rust toolchain is pinned in rust-toolchain.toml; code-generation tools are
# pinned in tools/Cargo.toml and installed into .tools/ on first use.

.PHONY: build test lint lint-fix generate-api contracts-lint contracts-build run

build: ## Compile the workspace
	cargo build --workspace --all-targets

test: ## Unit tests
	cargo test --workspace

lint: ## Formatting and static analysis
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

lint-fix: ## Format, and apply clippy's suggested fixes
	cargo fmt --all
	cargo clippy --workspace --all-targets --fix --allow-dirty -- -D warnings

generate-api: ## Regenerate api/src/generated from api/openapi/todo.yaml
	scripts/generate-api.sh

contracts-lint: ## Lint the OpenAPI contracts (Docker)
	./contracts/lint.sh

contracts-build: ## Bundle contracts/ into api/openapi/todo.yaml (Docker)
	./contracts/build.sh

run: ## Run the server locally
	cargo run
