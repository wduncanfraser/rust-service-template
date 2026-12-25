# Authentication

Users sign in with Discord (the OAuth 2.0 authorization-code flow, scope `identify`). The service keeps each session in
Valkey, through redis-rs. The browser holds only the session's id, in a signed cookie.

## Signing in

- **`GET /login`** generates a random `state`, binds it to the browser with an `oauth_state` cookie, and redirects to
  Discord. The cookie lasts 10 minutes and is `HttpOnly` and `SameSite=Lax`, so it survives the redirect back from
  Discord.
- **`GET /callback`** checks the `state` Discord returns against the cookie before anything else. This stops login CSRF,
  where another site signs the user in to an account of its choosing. It then exchanges the code for tokens, looks the
  user up, stores the session, sets the session cookie, and redirects to `AUTHENTICATION_OAUTH_POSTLOGINREDIRECTURL`.
- **Single-use state.** `/callback` clears the `oauth_state` cookie whatever the outcome.
- **Failures.** A mismatched `state`, denied consent (an `error` and no `code`) or a code Discord rejects (a 400 or 401
  answer) is a 401, not a new login. If Discord can't be reached, or answers with anything else (a 429 included), it's a
  502.

## Sessions

- **Storage.** The session, with the user's OAuth tokens, is stored in Valkey. The tokens never reach the browser. Each
  user's sessions are also listed in an index, for `GET /sessions`. The index expires with the user's last session, and
  each session write drops the entries that have expired.
- **Cookie.** The cookie holds the session id, signed (HMAC-SHA256) with `AUTHENTICATION_SESSIONSIGNINGKEY`. It's named
  by `AUTHENTICATION_SESSIONCOOKIENAME`, and it's `HttpOnly`, `SameSite=Lax`, and `Secure` when
  `AUTHENTICATION_OAUTH_CALLBACKURL` is `https`.
- **Lifetime.** A session expires with the user's Discord token. The cookie's `Max-Age` runs until the session expires,
  and it's re-sent with the new expiry after a refresh.
- **Refresh.** Within a day of expiry, the next request refreshes the tokens with Discord and re-sends the cookie. If
  Discord refuses the refresh (a 400 or 401 answer), the request is a 401 and the user signs in again. The refused
  session isn't deleted: it stays until it expires or the user signs in again, and each request with it tries the
  refresh again. Deleting it could end a session another request has just refreshed. A session with no refresh token is
  used until it expires, then the user signs in again. If Discord can't be reached, or answers with anything else (a 429
  included), the session is still valid: the request goes ahead with it, and the next one tries the refresh again. A
  refresh that has started finishes even if the request is cancelled: Discord may already have replaced the refresh
  token.
- **Logout during a refresh.** A refresh stores the new session only if the stored one still has the refresh token it
  used. A logout while a refresh is under way therefore holds: the refresh's request is a 401, and the session isn't
  brought back.
- **Several requests at once.** A page often sends several requests together, and each one refreshes a session close
  to expiry. A provider that accepts a refresh token only once refuses all but the first. So after a refusal, the
  session is read again: if another request has already refreshed it, the request uses that session instead of
  returning a 401.

## Requiring a session

A request to `/api/v1` or `/sessions` without a valid session gets a 401 from `authn::require_session`. It's checked
before routing, so an unknown path or a wrong method is a 401 too. Handlers read the signed-in user with
`authn::current_user()`. If Valkey can't be reached to check the session, the request is a 500, not a 401: it's an
outage, and the user is still signed in.

The service never redirects to `/login`. A frontend sends the user there itself, because a redirect would take its
`fetch` call to Discord's login page.

## Endpoints

- **`GET /sessions`** lists the user's live sessions as `{userId, expiration}`.
- **`POST /logout`** deletes the session and its cookie and answers 204, with or without a session. It's a POST so
  another site can't sign a user out: `SameSite=Lax` sends the cookie on a cross-site GET navigation, but not on a POST.
  A frontend calls it with `fetch` and then routes the user itself. If the session can't be deleted, it's a 500: the
  session may still be valid, so the client should try again. The cookie is cleared either way.

Signing in locally needs a Discord application; see [Running Locally](../README.md#running-locally). The cookie,
provider and redirect settings are in [Configuration](../README.md#configuration).

## Replacing sign-in

Discord and server-side sessions are an example. A service behind a central OpenID Connect (OIDC) provider might check a
JWT on each request instead, or leave that to a gateway. The rest of the service doesn't depend on the mechanism.

- **What stays.** Every protected request is authenticated before routing, and one that isn't gets a 401 Problem. The
  `require_session` middleware (`src/authn/routes.rs`) makes the user's id available to handlers through
  `current_user()`. Services and authorization checks see only that id.
- **What changes.** Replace `require_session` with a middleware that verifies the token (with the `jsonwebtoken` crate,
  for example) and sets the same `CURRENT_USER` task-local. It's layered onto the API routes in `src/app.rs`. Change the
  contract's `SessionCookie` security scheme to match (`type: http` with `scheme: bearer`, for a JWT).
- **What goes away with JWTs.** The Discord client, the session store, the session cookie and its settings, and
  `/login`, `/callback`, `/logout` and `/sessions`. Sessions are the only use of Valkey, so it goes too.
- **User ids.** OpenFGA's relationships name users by id. If the new provider's ids (a JWT's `sub`) differ from
  Discord's, the existing relationships need migrating.
