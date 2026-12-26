#!/usr/bin/env bash
# Writes signed-in sessions for load-test users straight into Redis, so the load test can run as many users
# without signing in through Discord.
#
#   SESSION_SIGNING_KEY=<hex key the service runs with> ./seed-sessions.sh 500
#   ./seed-sessions.sh --clean
#
# Each user n gets the user id loadtest-<n> and one session that expires in 7 days (too far off to be
# refreshed, so Discord is never called). The cookie values go to sessions.json, one per user, for
# load-test.ts's SESSIONS_FILE. --clean deletes the sessions listed there, and the file.
#
# REDIS_CLI is the command that reads Redis commands on stdin. The default reaches the compose stack's
# Valkey; run the script from inside the repository so docker compose finds compose.yaml.
set -euo pipefail

redis_cli=${REDIS_CLI:-docker compose exec -T valkey valkey-cli -a valkey --no-auth-warning}
file=${SESSIONS_FILE:-$(dirname "$0")/sessions.json}
ttl=$((7 * 24 * 60 * 60))

usage() {
  echo "usage: SESSION_SIGNING_KEY=<hex key> $0 <users> | $0 --clean" >&2
  exit 2
}

# The session ids in sessions.json: each cookie value is "<id>/<signature>".
ids() { grep -o '"[0-9a-f]*/' "$file" | tr -d '"/'; }

if [ "${1:-}" = --clean ]; then
  [ -f "$file" ] || { echo "no $file" >&2; exit 1; }
  n=0
  ids | while read -r id; do
    n=$((n + 1))
    echo "DEL session:$id user:loadtest-$n:sessions"
  done | $redis_cli >/dev/null
  rm -- "$file"
  echo "deleted the sessions in $file"
  exit 0
fi

users=${1:-}
[[ "$users" =~ ^[1-9][0-9]*$ ]] || usage
key=${SESSION_SIGNING_KEY:?set SESSION_SIGNING_KEY to the hex session signing key the service runs with}

expires_at=$(($(date +%s) + ttl))
# GNU date takes -d @<epoch>; BSD date takes -r <epoch>.
expiration=$(date -u -d "@$expires_at" +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || date -u -r "$expires_at" +%Y-%m-%dT%H:%M:%SZ)

cookies=()
commands=""
for n in $(seq 1 "$users"); do
  id=$(openssl rand -hex 32)
  user="loadtest-$n"
  signature=$(printf '%s' "$id" | openssl dgst -sha256 -mac HMAC -macopt "hexkey:$key" -r | cut -d' ' -f1)
  session="{\"userId\":\"$user\",\"accessToken\":\"loadtest\",\"refreshToken\":null,\"expiration\":\"$expiration\"}"
  commands+="SET session:$id '$session' EXAT $expires_at"$'\n'
  commands+="ZADD user:$user:sessions ${expires_at}000 $id"$'\n'
  commands+="EXPIREAT user:$user:sessions $expires_at"$'\n'
  cookies+=("\"$id/$signature\"")
done
printf '%s' "$commands" | $redis_cli >/dev/null

(IFS=,; printf '[%s]\n' "${cookies[*]}") >"$file"
echo "wrote $users sessions; cookies in $file"
