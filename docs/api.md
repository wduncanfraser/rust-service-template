# API

The contract-first workflow, how requests are checked and errors reported, and how the API is versioned. The status
codes are summarized in the [README](../README.md#api-at-a-glance).

## Contract and code generation

Generated code is committed, and CI fails if it drifts.

- **API.** Edit `contracts/todo/`, then run `make contracts-build` followed by `make generate-api`. Never edit
  `api/openapi/todo.yaml` or `api/src/generated/`.

`make generate-api` runs `scripts/generate-api.sh`, which:

1. installs the openapi-to-rust release pinned in `tools/Cargo.toml` into `.tools/` (once per version);
2. copies the spec to `target/codegen/`, renaming the `ProblemDetails` schema to `ApiProblem`;
3. generates `api/src/generated/` from that copy and formats it.

The rename works around [openapi-to-rust#140](https://github.com/gpu-cli/openapi-to-rust/issues/140): the generator
defines its own `ProblemDetails` type for request-validation errors, which shadows a spec schema of the same name.
Schema names never reach the wire, so the JSON is unchanged; in Rust, the spec's error body is `ApiProblem`. Remove the
rename from the script once the issue is fixed.

After regenerating, check `api/src/generated/REQUIRED_DEPS.toml` against `api/Cargo.toml`: the generator lists the
dependencies its output needs there.

## Request validation and errors

Every error is RFC 9457 Problem Details (`application/problem+json`): `type`, `title` (the status text), `status`,
`detail`, `instance` (`urn:request:<request id>`) and, on a 400 or 422, `errors`. The statuses and their `type`s are
listed in the [README](../README.md#api-at-a-glance).

Requests are checked against the spec by the generated router before any handler runs; a middleware
(`http::contract`) rewrites its rejections into the shape above. Lock timeouts are 500s too.

`errors` lists what's wrong, one item per error. Each item has a machine-readable `code` and a human-readable `detail`,
and names its source: `pointer` (an RFC 6901 JSON Pointer into the request body; `""` is the whole body), `parameter` or
`header`. The `ErrorItem` schema in the contract lists the codes. A 400's `detail` is `The request doesn't match the API
specification` and its items have a fixed `detail` per code, in the service's own words: the router's message is logged,
never returned. A 422's items carry the rule's own message.

```json
{"type": "https://example.com/errors/bad-request", "title": "Bad Request", "status": 400,
 "detail": "The request doesn't match the API specification", "instance": "urn:request:…",
 "errors": [{"pointer": "/name", "code": "INVALID_SIZE", "detail": "Does not meet the length constraint."}]}
```

An empty description is the exception: the generated validator checks a nullable string as either a string or null,
and reports only that neither matched, so its item is `GENERIC_VALIDATION_ERROR` (`Is invalid.`).

## Versioning

The API is versioned by path: `/api/v1` is the published version. Within a version, changes must be backward compatible:

- **Allowed:** new endpoints, new optional request fields and parameters, new response fields, and new enum values.
  Clients must ignore response fields they don't know and tolerate enum values they don't know.
- **Breaking:** removing or renaming anything, making a request field or parameter required, tightening a constraint (a
  shorter `maxLength`, a narrower pattern), changing a type, or removing an enum value.

CI enforces this. The `api-breaking-changes` job compares each PR's bundled contract (`api/openapi/todo.yaml`) with
`main` using [oasdiff](https://github.com/oasdiff/oasdiff), and fails on a breaking change; possible breaks it isn't
sure of are reported as warnings. To run the same check locally:

```bash
git show origin/main:api/openapi/todo.yaml > /tmp/base.yaml
docker run --rm -v /tmp:/base -v "$PWD":/spec -w /spec tufin/oasdiff \
  breaking /base/base.yaml api/openapi/todo.yaml --fail-on ERR
```

A breaking change ships as a new path version (`/api/v2`), served alongside `v1`. Mark the operations it replaces
`deprecated: true` in the contract, and have their responses carry the `Deprecation`
([RFC 9745](https://www.rfc-editor.org/rfc/rfc9745)) and `Sunset` ([RFC 8594](https://www.rfc-editor.org/rfc/rfc8594))
headers, so clients see the date `v1` goes away. Remove `v1` only after that date. That removal is the one intended
break: it's coordinated with the API's clients, and merged by a repository admin overriding the check. The template
ships no `v2` and no deprecation headers; these are the steps to follow when one is needed.

`info.version` in the contract is its semantic version: bump the minor version for an additive change and the patch
version for a documentation-only one, in the same PR.
