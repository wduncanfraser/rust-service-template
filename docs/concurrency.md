# Concurrent updates

Todo lists and todos carry a `version`: 1 when created, and one higher after each update. Reads, updates and creates
return it in the body and as a strong `ETag` (`"3"`). The updates and deletes (`PUT` and `DELETE` on
`/api/v1/todo-lists/{list-id}` and `/api/v1/todo-lists/{list-id}/todos/{todo-id}`) take an optional `If-Match` header,
so two clients editing the same resource can't silently overwrite each other.

- **Use.** Send the `ETag` of the version the client last read (or `"<version>"` from a listing). If the resource has
  changed since, nothing is written and the response is a 412 (`precondition-failed`): read it again, reapply the
  change, and retry. `*` requires only that the resource exists. Without `If-Match` the change applies whatever the
  version, so the last write wins.
- **Comparison.** Strong (RFC 9110): a weak tag (`W/"3"`) never matches. A list of tags matches if any one does. A
  malformed header is a 400.
- **Order.** The authorization check comes first, then existence, then the version: a caller without access gets the 404
  or 403 they'd get anyway, never a 412.
- **How.** The service reads the row `FOR UPDATE`, compares its version with `If-Match`, applies the change in the
  domain, and writes it with `UPDATE ... SET version = version + 1 WHERE id = $1 AND version = $2`. The lock makes the
  comparison hold until the write; the version in the `WHERE` is a guard, so a write path that skips the lock fails (a
  500) instead of losing an update. A delete with `If-Match` reads under lock and compares the same way.
- **Creates.** A 201 carries the new resource's `ETag`. An idempotent replay carries the `ETag` of the stored body,
  which may be stale by then; using it gets a 412.
