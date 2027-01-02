# Dependencies are compiled in their own layer with cargo-chef, so a change to the service's code rebuilds only
# the service: `planner` reduces the workspace to a recipe (manifests, lockfile, toolchain), and `build` compiles
# the recipe's dependencies before copying in the sources. The dependency layer is reused until the recipe changes.

# Base stage: the toolchain and cargo-chef, shared by `planner` and `build`. The Debian release (trixie) matches
# the runtime image's glibc. rust-toolchain.toml selects the compiler: when it's ahead of this image, rustup
# installs it here, once. cargo-chef's version is pinned in tools/Cargo.toml (updated by Dependabot).
FROM rust:1.101.0-slim-trixie AS chef
WORKDIR /src
COPY rust-toolchain.toml ./
COPY tools/Cargo.toml tools/
RUN version=$(sed -nE 's/^cargo-chef = "=([^"]+)"$/\1/p' tools/Cargo.toml) \
  && cargo install cargo-chef --locked --version "=${version:?no cargo-chef pin in tools/Cargo.toml}" \
  && rm -rf "$CARGO_HOME/registry"

# Stage 1: the recipe. It changes only when a manifest, the lockfile or the toolchain does.
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# Stage 2: build a release binary: dependencies from the recipe, then the service.
# Queries are checked against the committed .sqlx/ cache, so the build needs no database.
FROM chef AS build
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json --bin rust-service-template
COPY . .
RUN cargo build --release --locked --bin rust-service-template

# Stage 3: minimal runtime: glibc and libgcc only, no shell or package manager, non-root user.
# Keep the Debian release in the tag: Dependabot won't move cc-debian13 to a future Debian 14.
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /src/target/release/rust-service-template /server
USER nonroot:nonroot
# 8080 serves the API; 9090 is the management port (health probes, metrics and the log level), never routed by an
# ingress.
EXPOSE 8080 9090
ENTRYPOINT ["/server"]
