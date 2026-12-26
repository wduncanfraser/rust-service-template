# E2E Test Suites

We use k6 for E2E testing: Both for user journeys and load testing.

## Requirements

- [k6](https://grafana.com/docs/k6/latest/set-up/install-k6/)
- [openapi-to-k6](https://github.com/grafana/openapi-to-k6?tab=readme-ov-file#getting-started)

## Client Generation

We use the following for generating k6 http clients from OpenAPI specifications: [openapi-to-k6](https://github.com/grafana/openapi-to-k6)

Example:

```bash
openapi-to-k6 ../api/openapi/todo.yaml generated/
```

## Load Test

Our load test does a set order of CRUD operations and cleans up all data it creates so it can theoretically be run in
any environment.

Default configuration is for 500 virtual users running the full workload every second for 1 minute. `--vus` and
`--duration` override them.

Every request is authenticated, so each virtual user needs a session cookie. There are two ways to get them.

### Many users (seeded sessions)

`seed-sessions.sh` writes signed-in sessions straight into Redis, one per user, and their cookie values to
`sessions.json`. With `SESSIONS_FILE`, virtual user n runs as user n, so each sees only its own lists, as real users
would. The script needs the hex session signing key the service runs with (`AUTHENTICATION_SESSIONSIGNINGKEY`) and
access to Redis, so it suits local and test environments. Seed at least as many users as virtual users.

```bash
SESSION_SIGNING_KEY="<hex signing key>" ./seed-sessions.sh 500
k6 run -e SESSIONS_FILE=sessions.json load-test.ts
./seed-sessions.sh --clean
```

By default it runs `valkey-cli` in the compose stack's `valkey` container. To reach another Redis, set `REDIS_CLI` to
a command that reads Redis commands on its standard input, such as `redis-cli -h <host> -a <password>`.

### One user (your own cookie)

Log in through `http://localhost:8080/login`, then copy the value of the `example-cookie-id` cookie from your browser.
Every virtual user runs as you, so every listing returns what all of them have created.

```bash
k6 run -e BASE_URL="http://localhost:8080/api/v1" -e COOKIE="<session cookie value>" load-test.ts
```

Set `COOKIE_NAME` if the service's `AUTHENTICATION_SESSIONCOOKIENAME` isn't `example-cookie-id`.
