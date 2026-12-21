# Migrations image: dbmate with this service's migrations baked in, so a release ships its schema
# changes as a versioned artifact (run it as a pre-deploy job or init container). This FROM line is
# the only place the dbmate version is pinned; Dependabot keeps it current.
FROM ghcr.io/amacneil/dbmate:2.39

COPY migrations /db/migrations

# Production defaults: wait for the database, apply migrations strictly in order, and skip the
# schema dump (it needs a writable db/schema.sql; local development and CI re-enable it).
ENV DBMATE_MIGRATIONS_DIR=/db/migrations \
    DBMATE_NO_DUMP_SCHEMA=true
USER 65532
CMD ["--wait", "migrate", "--strict"]
