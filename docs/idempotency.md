# Idempotency keys

The creates (`POST /api/v1/todo-lists` and `POST /api/v1/todo-lists/{list-id}/todos`) take an optional `Idempotency-Key`
header, so a client that times out can retry without creating twice. A client sends a new unique value, such as a UUID,
for each create and the same value on each retry of it.

- **Replay.** The first request with a key creates the resource. A retry with the same key and the same request gets the
  first response back, the same status and the same bytes, and creates nothing. A request without the header behaves as
  before.
- **Same request.** A request is identified by a fingerprint: the SHA-256 of its method, path and body bytes. Reusing a
  key with another body, or on another endpoint, is a 422 (`idempotency-key-reused`) whose error item names the header.
  The body is compared byte for byte, so a retry must resend the body it sent, not re-encode it: other whitespace or
  member order is a different request.
- **Scope.** Keys belong to the signed-in user: two users' identical keys don't collide.
- **Same transaction.** The key is stored in the create's own transaction (`core::idempotency`), so the key and the
  resource commit together or not at all. A request that fails (a 404, a 500, a validation error) stores nothing, and
  its key can be retried. A retry that arrives while the first request is still running waits for it to commit, then
  gets its response; the wait holds a pooled database connection.
- **Expiry.** A key is remembered for `IDEMPOTENCY_TTL` (default `24h`); after that it's new again. The hourly
  `idempotency.purge_expired` job deletes expired keys.
- **Order.** Validation and the authorization check run before the key is looked at, as for any create, so a retry after
  the user lost access to the list is a 404, not a replay.

A service makes a create idempotent by running it through `Idempotency::run` inside its transaction, which replays a
stored response or runs the create and stores its response. Its handler builds the
`idempotency::Request` from the header (`http::idempotency::request`) and turns a replay back into its response
(`http::idempotency::replayed`).
