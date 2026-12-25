# Concurrent updates

Two clients editing the same resource could overwrite each other's changes without noticing. To prevent that, the
resource carries a version, and an update or delete can say which version it expects.

In this template, todo lists and todos carry a version, and `PUT` and `DELETE` on `/api/v1/todo-lists/{list-id}` and
`/api/v1/todo-lists/{list-id}/todos/{todo-id}` accept `If-Match`. The rest of this doc applies to any resource you give
a `version` column.

## Using it

- **Versions.** A resource's `version` is 1 when it's created, and one higher after each update. Reads, creates and
  updates return it in the body and in the `ETag` header, as `"3"`.
- **Conditional changes.** An update or delete takes an optional `If-Match` header. Send the `ETag` you last read, or
  `"<version>"` from a listing.
- **Stale version.** If the resource has changed since, nothing is written and the response is a 412
  (`precondition-failed`). Read it again, reapply your change, and retry.
- **Other forms.** `*` only requires that the resource exists. A list of tags matches if any one of them does. Without
  `If-Match` the change applies whatever the version, so the last write wins.
- **Weak tags never match.** The comparison is strong (RFC 9110), so a weak tag such as `W/"3"` never matches. A
  malformed header is a 400.
- **Order of checks.** Permission comes first, then existence, then the version. A caller without access gets the same
  404 or 403 as without `If-Match`, never a 412.
- **Creates.** A 201 carries the new resource's `ETag`. A replayed create ([Idempotency keys](idempotency.md)) carries
  the `ETag` of the stored response, which may be out of date by then; using it gets a 412.

## How it works

The service reads the row with `FOR NO KEY UPDATE`, which locks it against other changes until the transaction ends.
It doesn't wait on a todo being created in a list: that insert's foreign key check locks the list with `FOR KEY
SHARE`, which `FOR UPDATE` would wait for. It compares the row's version with `If-Match`, applies the change through
the domain model, and writes it with
`UPDATE ... SET version = version + 1 WHERE id = $1 AND version = $2`.

The lock keeps the version from changing between the check and the write. The version in the `WHERE` is a safety net: a
write path that skipped the lock would update nothing and fail with a 500, instead of silently losing an update. A
delete with `If-Match` reads under the lock and compares the same way.
