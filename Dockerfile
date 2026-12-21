# Stage 1: build a release binary. The Debian release (trixie) matches the runtime image's glibc.
# rust-toolchain.toml selects the compiler: when it's ahead of this image, rustup installs it here.
# Queries are checked against the committed .sqlx/ cache, so the build needs no database.
FROM rust:1.100.1-slim-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked --bin rust-service-template

# Stage 2: minimal runtime: glibc and libgcc only, no shell or package manager, non-root user.
# Keep the Debian release in the tag: Dependabot won't move cc-debian13 to a future Debian 14.
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /src/target/release/rust-service-template /server
USER nonroot:nonroot
EXPOSE 8080
ENTRYPOINT ["/server"]
