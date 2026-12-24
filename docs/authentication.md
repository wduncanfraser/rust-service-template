# Authentication

Users sign in with Discord (OAuth 2.0 authorization code flow, scope `identify`). The session lives in Valkey; the
browser holds only its id, signed.

- **`GET /login`** generates a random `state`, binds it to the browser with a 10-minute `oauth_state` cookie
  (`HttpOnly`, `SameSite=Lax` so it survives the redirect back from Discord), and redirects to Discord.
- **`GET /callback`** clears that cookie and checks the returned `state` against it before anything else, which stops
  login CSRF. It then exchanges the code, looks the user up, stores the session, sets the session cookie and redirects
  to `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL`. A mismatched `state`, denied consent (`error`, no `code`) or a code
  Discord rejects is a 401 Problem Details; a Discord outage or server error is a 502.
- **`POST /logout`** deletes the session and the cookie, and answers 204, with or without a session. It's a POST so
  another site can't sign a user out: `SameSite=Lax` sends the cookie on a cross-site GET navigation, not on a POST. A
  frontend calls it with `fetch` and then routes the user itself.
- **`GET /sessions`** lists the signed-in user's live sessions as `{userId, expiration}`. Tokens never leave the server.

Sessions expire with the user's token. The cookie holds the session id, signed with `AUTHENTICATION_SESSIONSIGNINGKEY`.

`/api/v1` and `/sessions` require a session: `authn::require_session` answers 401 without a valid one, and
within a day of expiry refreshes the tokens and re-issues the cookie. Handlers read the user with
`authn::current_user()`.

A request to `/api/v1` or `/sessions` without a valid session gets a 401, checked before the route, so an unknown path
or wrong method is a 401 too. A frontend sends the user to `/login` itself; a redirect would take its `fetch` into
Discord's login page.

Signing in locally needs a Discord application; see [Running Locally](../README.md#running-locally). The cookie,
provider and redirect settings are in [Configuration](../README.md#configuration).
