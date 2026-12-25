# Authorization

Who may do what is decided by relationships, not by an owner column in the database. This is relationship-based access
control (ReBAC), using [OpenFGA](https://openfga.dev/). OpenFGA stores tuples, facts such as "user alice is an editor of
list 42", and answers questions such as "can alice write list 42?".

## Model

The model in `fga/authorization-model.fga` follows a common pattern: users get relations on a parent resource, and its
children inherit the parent's permissions. In this template the parent is a todo list and the child a todo.

- **Source of truth.** The model is [`fga/authorization-model.fga`](../fga/authorization-model.fga). This doc only
  summarizes it.
- **Lists.** A user is an `owner`, `editor` or `viewer` of a todo list. Those relations grant `can_read`, `can_write`
  and `can_delete`: an owner has all three, an editor can read and write, and a viewer can read.
- **Todos.** A todo has no relations of its own. A `parent_list` tuple links it to its list, and it inherits the list's
  permissions, so a todo can't be shared on its own.
- **Sharing single todos** would be mostly a model change: give `type todo` its own relations and combine them with the
  inherited ones. The code already checks the specific resource and writes tuples generically. One gap remains, covered
  under [Deleting a resource](#deleting-a-resource).

## Checks

- **404 or 403.** A user with no access at all gets a 404, so the resource's existence isn't revealed. A user who can
  read the resource but lacks the permission for the action gets a 403. `check` returns `NotFound` or `Forbidden`,
  telling the two apart by following a denied permission with a `can_read` check.
- **The interface.** Services use the `core::authorization::AuthorizationService` trait (implemented by
  `OpenFgaAuthorizationService`): `check`, `list_resource_ids`, `write_tuples`, `delete_tuples` and
  `delete_all_tuples_for`.
- **Consistency.** Checks use OpenFGA's default, strong consistency, so a permission change applies from the next
  request, and a tuple can be checked as soon as it's written. If you enable OpenFGA's check cache or read replicas,
  that guarantee weakens. Where a user must see their own change at once, pass a stronger
  [`consistency`](https://openfga.dev/docs/interacting/consistency) preference on the check and list calls, or accept a
  short delay.

## Transactions

- **Checks run before the transaction**, so a slow OpenFGA call never holds a database connection from the pool.
- **Tuple writes run inside it.** A new resource's `owner` tuple (here, a new list's) is written before the commit. If
  the write fails, the row is rolled back, so nothing is saved that nobody can reach. If the transaction doesn't commit
  after the write, the tuple stays. It names a resource that doesn't exist, so it grants nothing, like the tuples a
  delete leaves until its job runs.
- **Tuple deletes run after it**, as a background job (next section).

## Deleting a resource

- **Every tuple must go.** OpenFGA has no cascading delete, and leftover tuples would keep shares and links alive
  forever. `delete_all_tuples_for` reads every tuple involving the resource and deletes them, in chunks of up to 100
  (OpenFGA's limit per write).
- **Order.** It deletes the links pointing at the resource first (such as its children's `parent_list` links), then the
  resource's own relations.
- **Derived from the model.** Which links can point at a type comes from the authorization model: every relation that
  can directly relate it, apart from wildcards. A relation added to `fga/authorization-model.fga` is cleaned up with no
  code change.
- **After the commit.** Postgres and OpenFGA can't share a transaction, so the cleanup doesn't run in the request. The
  delete commits the row's removal together with a [background job](background-jobs.md), `authorization.delete_tuples`.
  The job calls `delete_all_tuples_for` after the commit and retries until it succeeds; running it twice is harmless.
- **Leftovers are harmless meanwhile.** Listings return only resources whose rows exist. A request for a deleted
  resource passes its check but finds no row, so it's a 404. Adding a todo to a deleted list is a 404 too: the insert
  fails on the list's foreign key.
- **Limits.** Tuples written through a relation that a newer model removed aren't found. Only one level is cleaned:
  resources the database deletes along with this one (such as a list's todos, through `ON DELETE CASCADE`) lose their
  links to it but keep their own tuples. In this template a todo has no tuples of its own, so nothing is left behind.
  Children with their own relations, such as per-todo sharing, would need this handled.

## Listing

- **Everything readable.** A listing returns everything the user can read, including what others shared with them (here,
  `GET /todo-lists` and `GET /todos`). `list_resource_ids` gets the ids from OpenFGA's ListObjects API, and the listing
  query fetches those rows.
- **Scale limit.** ListObjects returns at most about 1000 objects per call, and calling it on every request doesn't
  scale once a user can reach many resources. A service at that scale should keep its own "who can see what" table in
  the database, kept current from OpenFGA's change feed (`/changes`), and join it into the listing query.

## Store and provisioning

- **Provisioning.** The store and model are created automatically: by the `fga-provision` service in
  `docker compose up`, and in the integration tests by the same provisioning image (built from `fga/provision/`),
  against a fresh OpenFGA container for each run.
- **Compose.** OpenFGA keeps its data in its own `openfga` database on the shared Postgres (created by
  `db/dev/init-db.sh`), so stores, models and tuples survive `docker compose down` and `up`. The `openfga-migrate`
  service creates OpenFGA's schema. `fga-provision` creates the `todo` store and model only if they don't exist yet, so
  repeated `up` never creates a duplicate.
- **Choosing the store.** Without `OPENFGA_STOREID`, the service finds the store by its name, `OPENFGA_STORENAME`, which
  is convenient locally. Store names aren't unique (if several stores share the name, the lookup fails), so set
  `OPENFGA_STOREID` in any shared environment.
- **First use.** The store and its latest model are looked up on first use, not at startup, so the service starts while
  OpenFGA is down or not yet provisioned. A failed lookup is retried by the next call. Once found, they're kept, so a
  new model version takes effect at the next start.
- **Changing the model.** Write the new model to the store (`fga model write`) before deploying the code that uses it.
  Replicas already running keep the model they loaded. Any replica that starts later loads the newest model, even one
  still running the old code, so the new model must work for the old code too. Add relations first, and remove one only
  after no running version checks it. If a new relation needs tuples for existing resources, write them with a backfill
  job before relying on them.
