# Migrations image: dbmate with this service's migrations baked in, so a release ships its schema
# changes as a versioned artifact (run it as a pre-deploy job or init container).

# The upstream dbmate image. It's the `dev` target: compose and CI's schema check use it with db/
# mounted, because writing db/schema.sql needs its pg_dump. It's also where the shipped image's dbmate
# comes from, so this FROM line is the only place the dbmate version is pinned; Dependabot keeps it
# current.
FROM ghcr.io/amacneil/dbmate:2.39 AS dev

# What ships: the static dbmate binary on distroless, with no shell, no package manager and no
# database clients. Keep the Debian release in the tag: Dependabot won't move static-debian13 to a
# future Debian 14.
FROM gcr.io/distroless/static-debian13:nonroot
COPY --from=dev /usr/local/bin/dbmate /usr/local/bin/dbmate
COPY migrations /db/migrations

# Production defaults: wait for the database, apply migrations strictly in order, and skip the
# schema dump (it needs pg_dump and a writable db/schema.sql; the dev target re-enables it).
ENV DBMATE_MIGRATIONS_DIR=/db/migrations \
    DBMATE_NO_DUMP_SCHEMA=true
USER nonroot:nonroot
ENTRYPOINT ["/usr/local/bin/dbmate"]
CMD ["--wait", "migrate", "--strict"]
