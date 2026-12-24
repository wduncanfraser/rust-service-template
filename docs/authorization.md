# Authorization

Access control is relationship-based (ReBAC), with OpenFGA. The model is `fga/authorization-model.fga`, the source of
truth:

- A user is an `owner`, `editor` or `viewer` of a todo list, which gives them `can_read`, `can_write` and `can_delete`
  on it (owner: all three; editor: read and write; viewer: read).
- A todo has no relations of its own. Its `parent_list` tuple points at its list, and it inherits the list's
  permissions. Sharing a single todo would be a model change: give `type todo` its own relations and union them with the
  inherited ones. Services check a specific resource and write tuples generically, so their code wouldn't change, except
  for one gap: deleting a list removes its todos through the database cascade, and tuple cleanup runs for the list only,
  so the todos' own relations would be left behind.

`core::authorization::AuthorizationService` is the interface the services use; `OpenFgaAuthorizationService`
implements it.

- **`check`** tells "no access at all" from "can see it, can't do this": after a denied permission it checks
  `can_read`, and returns `NotFound` (reported as 404, so the resource's existence isn't revealed) or `Forbidden`
  (403).
- **`list_resource_ids`** returns everything a user can read, including what others shared with them; the listing
  endpoints query the database for those ids. It uses OpenFGA's `ListObjects`, which caps its result (1000 objects by
  default). That suits this template, not a service where a user can reach many resources: there, keep a "who can see
  what" table in the database, synced from OpenFGA's change feed, and join it into the listing query.
- **`delete_all_tuples_for`** removes every tuple a deleted resource takes part in, since OpenFGA has no cascading
  delete. It reads them, then deletes in chunks of 100 (OpenFGA's limit per write): first the links pointing at the
  resource (a list's todos' `parent_list`), then the relations on it. Which links point at a type comes from the
  authorization model (every relation that may directly relate it, wildcards aside), so a relation added to
  `fga/authorization-model.fga` is cleaned up without code changes. Two limits: tuples written through a relation a
  newer model removed aren't found, and only one level is cleaned, so resources the database cascade removes with this
  one (a list's todos) keep their own tuples apart from their links to it; today a todo has none. Postgres and OpenFGA
  aren't one transaction, so the cleanup doesn't run in the request: the delete commits the row removal together with a
  [background job](background-jobs.md), which runs `delete_all_tuples_for` after commit and retries it until it succeeds
  (it's idempotent). Until then the leftover tuples are harmless: listings only return resources whose rows exist, and a
  check on a deleted resource is a 404.

The store and its latest model are resolved on first use, not at startup, so the service starts while OpenFGA is down or
not yet provisioned. A failed resolution is retried by the next call; once resolved they're kept, so provisioning a new
model version takes effect at the next start.
