# Idempotency keys

A client whose create request times out can't tell whether the create happened. An `Idempotency-Key` header makes a
retry safe: the retry gets the first response back instead of creating a second resource.

The header is optional. Without it, a create behaves as usual. In this template, both creates accept it:
`POST /api/v1/todo-lists` and `POST /api/v1/todo-lists/{list-id}/todos`. The rest of this doc applies to any create you
add it to.

## Using it

- **One key per create.** Send a new unique value, such as a UUID, for each create, and the same value on every retry of
  it. A key is 1–255 characters; anything else is a 400.
- **Replay.** The first request with a key creates the resource. A retry with the same key and the same request gets the
  first response back, with the same status and the same bytes, and creates nothing.
- **Resend the same body.** A retry is compared with the first request byte for byte. Resend the exact body you sent;
  don't rebuild it, because different whitespace or member order counts as a different request.
- **Reused key.** A key used for a different request (another body, or another endpoint) is a 422 with `type`
  `idempotency-key-reused`. Its error item names the header.
- **Per user.** Keys belong to the signed-in user, so two users' identical keys don't collide.
- **Expiry.** A key is remembered for `IDEMPOTENCY_TTL` (default `24h`). After that it's new again, and a retry creates
  again. The hourly `idempotency.purge_expired` job deletes expired keys, in batches of 1,000 until none are left.
- **Failures aren't stored.** A request that fails (a 404, a 500, a validation error) stores nothing, so its key can be
  retried.
- **Checks still apply.** Validation and the permission check run before the key is looked up, as for any create. A
  retry after the user lost access to the parent resource (here, the list a todo is created in) is a 404, not a replay.
- **Concurrent retries.** A retry that arrives while the first request is still running waits for it to finish, then
  gets its response. The wait holds a database connection from the pool.

## How it works

- **Fingerprint.** Each request is identified by a fingerprint: the SHA-256 hash of its method, its path (in lower case,
  since an id may be spelled in either) and its body bytes. A key stored with a different fingerprint is a reused key.
- **Same transaction.** The key is stored in the create's own transaction (`core::idempotency`), so the key and the
  resource are saved together or not at all.
- **In a service.** A service makes a create idempotent by running it through `Idempotency::run` inside its transaction,
  which replays a stored response or runs the create and stores its response. Its handler builds the
  `idempotency::Request` from the header (`http::idempotency::request`), and turns a replay back into its response
  (`http::idempotency::replayed`).
