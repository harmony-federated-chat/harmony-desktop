#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# End-to-end check of the desktop client against the compose stack: brings the stack up on spare
# ports, signs two users in the way a script can (Pocket ID one-time access token instead of a
# passkey, then the app's own `--enrol`), and lets them chat through the app's real backend.
#
# CORE_DIR (default ../harmony) and WEB_DIR (default ../harmony-web) name the sibling checkouts.
# SMOKE_KEEP=1 leaves the stack and the two profiles (in $DESKTOP_SMOKE_DIR) for a look.

set -euo pipefail

cd "$(dirname "$0")/.."
# The harmony repository (server stack, scripts/fed.sh): a sibling checkout unless CORE_DIR says
# otherwise; its web client comes from the harmony-web checkout next to it (WEB_DIR).
CORE_DIR=$(cd "${CORE_DIR:-../harmony}" && pwd)
export WEB_DIR=${WEB_DIR:-$CORE_DIR/../harmony-web}
PODMAN=${PODMAN:-podman}
COMPOSE=${COMPOSE:-$PODMAN compose}
HARMONY_PORT=${SMOKE_HARMONY_PORT:-20000}
POCKET_ID_PORT=${SMOKE_POCKET_ID_PORT:-20001}
PROJECT=${SMOKE_PROJECT:-harmony-desktop-smoke}
IMAGE=${IMAGE:-localhost/harmony-desktop-dev}
TARGET_VOL=${HARMONY_CACHE:-harmony-cargo-target}
TIMEOUT=${SMOKE_TIMEOUT:-300}
work=${DESKTOP_SMOKE_DIR:-$(mktemp -d)}
mkdir -p "$work"
envfile=$work/env
cat > "$envfile" <<EOT
POSTGRES_PASSWORD=$(openssl rand -hex 24)
POCKET_ID_ENCRYPTION_KEY=$(openssl rand -base64 32)
POCKET_ID_API_KEY=$(openssl rand -hex 32)
ADMIN_EMAIL=admin@example.org
HARMONY_PORT=$HARMONY_PORT
POCKET_ID_PORT=$POCKET_ID_PORT
POCKET_ID_APP_URL=http://localhost:$POCKET_ID_PORT
HARMONY_REQUIRE_PASSKEY=false
EOT
# Own image name, so the stack does not replace the image of other work.
cat > "$work/override.yaml" <<EOT
services:
  harmony:
    image: localhost/harmony-server:desktop-smoke
EOT
compose() { $COMPOSE -p "$PROJECT" -f "$CORE_DIR/compose.yaml" -f "$work/override.yaml" --env-file "$envfile" "$@"; }

cleanup() {
    status=$?
    [ "$status" -ne 0 ] && { echo "desktop smoke failed; logs follow" >&2; compose logs --tail 40 >&2 || true; }
    if [ -z "${SMOKE_KEEP:-}" ]; then
        compose down -v --remove-orphans >/dev/null 2>&1 || true
        rm -rf "$work"
    else
        echo "SMOKE_KEEP set: stack $PROJECT left running; profiles in $work/data" >&2
    fi
    exit "$status"
}
trap cleanup EXIT

base=http://localhost:$HARMONY_PORT
api_key=$(sed -n 's/^POCKET_ID_API_KEY=//p' "$envfile")
fetch() { curl -fsS --max-time 5 "$1"; }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
pid_post() { curl -fsS --max-time 10 -X "$1" -H "Content-Type: application/json" -H "X-API-KEY: $api_key" -d "$3" "http://localhost:$POCKET_ID_PORT/api/$2"; }
pid_api() { curl -fsS --max-time 5 -H "X-API-KEY: $api_key" "http://localhost:$POCKET_ID_PORT/api/$1"; }

compose down -v --remove-orphans >/dev/null 2>&1 || true
# podman-compose cannot pass the web client as a build context, so the image is built here.
PODMAN="$PODMAN" "$CORE_DIR/scripts/server-image.sh" localhost/harmony-server:desktop-smoke "$WEB_DIR"
compose up -d
deadline=$((SECONDS + TIMEOUT))
until [ "$(fetch "$base/readyz" 2>/dev/null || true)" = ready ]; do
    [ "$SECONDS" -ge "$deadline" ] && { echo "harmony did not become ready" >&2; exit 1; }; sleep 2
done
until fetch "http://localhost:$POCKET_ID_PORT/.well-known/openid-configuration" >/dev/null 2>&1; do
    [ "$SECONDS" -ge "$deadline" ] && { echo "pocket-id did not start" >&2; exit 1; }; sleep 2
done
until compose logs harmony 2>&1 | grep -q "identity provider setup done"; do
    [ "$SECONDS" -ge "$deadline" ] && { echo "harmony did not set Pocket ID up" >&2; exit 1; }; sleep 2
done
echo "ok: the stack is up"

provider=$(pid_api oidc/clients/harmony/scim-service-provider | json "d['id']")
sync() { curl -fsS --max-time 60 -X POST -H "X-API-KEY: $api_key" "http://localhost:$POCKET_ID_PORT/api/scim/service-provider/$provider/sync" >/dev/null; }

# A Pocket ID user, synced to Harmony, logged in through the authorize flow like a browser would.
# Prints the HSAT.
# A second call for a name that already exists signs in as the same user again (another device).
login_user() { # username
    local name=$1 id jar otp verifier challenge redirect idp cb back code
    if [ -s "$work/$name.id" ]; then id=$(cat "$work/$name.id"); else
    id=$(pid_post POST users "{\"username\":\"$name\",\"email\":\"$name@example.org\",\"emailVerified\":true,\"firstName\":\"${name^}\",\"lastName\":\"Test\",\"displayName\":\"${name^} Test\",\"isAdmin\":false}" | json "d['id']")
    echo "$id" > "$work/$name.id"
    sync
    local wait=$((SECONDS + 60))
    until compose exec -T postgres psql -U harmony -d harmony -tA -c "SELECT count(*) FROM actors WHERE external_id = '$id' AND active" | grep -q '^1$'; do
        [ "$SECONDS" -ge "$wait" ] && { echo "no actor for $name" >&2; return 1; }; sleep 2
    done
    fi
    jar=$work/$name.cookies
    otp=$(pid_post POST "users/$id/one-time-access-token" '{"ttl":"5m"}' | json "d['token']")
    curl -fsS --max-time 10 -c "$jar" -X POST "http://localhost:$POCKET_ID_PORT/api/one-time-access-token/$otp" >/dev/null
    verifier=$(python3 -c "import secrets; print(secrets.token_urlsafe(32))")
    challenge=$(python3 -c "import base64,hashlib,sys; print(base64.urlsafe_b64encode(hashlib.sha256(sys.argv[1].encode()).digest()).rstrip(b'=').decode())" "$verifier")
    redirect=http://127.0.0.1:59871/callback
    location() { curl -s --max-time 10 -o /dev/null -w '%{redirect_url}' "$@"; }
    idp=$(location "$base/.p2/core/v1/auth/authorize?response_type=code&redirect_uri=$redirect&state=s&code_challenge=$challenge&code_challenge_method=S256&client_hint=Harmony+desktop")
    cb=$(location -b "$jar" "$idp")
    back=$(location "$cb")
    code=$(python3 -c "import sys,urllib.parse; print(urllib.parse.parse_qs(urllib.parse.urlsplit(sys.argv[1]).query)['code'][0])" "$back")
    curl -fsS --max-time 10 -X POST "$base/.p2/core/v1/auth/token" \
        --data-urlencode grant_type=authorization_code --data-urlencode "code=$code" \
        --data-urlencode "redirect_uri=$redirect" --data-urlencode "code_verifier=$verifier" | json "d['access_token']"
}

mkdir -p "$work/data"
in_dev() { # extra podman args are in $EXTRA; command is the remaining arguments
    $PODMAN run --rm --network host --security-opt label=disable \
        -v "$PWD":/src -v "$CORE_DIR":/harmony:ro -v "$PWD/containers/cargo-local.toml":/usr/local/cargo/config.toml:ro \
        -v harmony-cargo-registry:/usr/local/cargo/registry \
        -v "$TARGET_VOL":/cache/target -v "$work/data":/data -e CARGO_TARGET_DIR=/cache/target \
        -e XDG_DATA_HOME=/data \
        -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 -e CARGO_INCREMENTAL=0 "$@"
}
in_dev -w /src "$IMAGE" cargo build -p harmony-desktop
# Profiles ending in a digit are further devices of the user without it (alice2: alice again).
for user in alice bob alice2 alice3; do
    hsat=$(login_user "${user%[0-9]}")
    in_dev -w /src -e HARMONY_HSAT="$hsat" "$IMAGE" \
        /cache/target/debug/harmony-desktop --enrol --profile "$user" --server "$base"
done
echo "ok: alice (three devices) and bob signed in with the app's own enrolment"

# "Add another device": a code is redeemed like a browser at /lc/<code> would (the cookie jar
# stands in for the browser), then a normal Harmony login finds the identity provider session and
# completes without a passkey. A cancelled code is used up. Making a code in Harmony needs the
# passkey confirmation, which a script cannot present, so the codes come from Pocket ID itself.
admin_api=$base/.p2/harmony-admin/v0
# Pocket ID rate limits redeeming codes per address, and the four sign-ins above used it up.
retry() { local n; for n in $(seq 12); do "$@" && return 0; sleep 5; done; return 1; }
hsat=$(login_user alice)
status=$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 -X POST -H "Authorization: Bearer $hsat" "$admin_api/me/login-link")
[ "$status" = 401 ] || { echo "a login link without the confirmation: $status" >&2; exit 1; }
mk_link() { pid_post POST "users/$(cat "$work/alice.id")/one-time-access-token" '{"ttl":"5m"}' | json "d['token']"; }
cancelled=$(mk_link)
retry curl -fsS --max-time 10 -o /dev/null -X DELETE -H "Authorization: Bearer $hsat" "$admin_api/me/login-link/$cancelled" \
    || { echo "cancelling a code failed" >&2; exit 1; }
# 404 (used up); a 429 (rate limit) is waited out.
for _ in $(seq 12); do
    status=$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 -X POST "http://localhost:$POCKET_ID_PORT/api/one-time-access-token/$cancelled")
    [ "$status" != 429 ] && break; sleep 5
done
[ "$status" != 200 ] && [ "$status" != 429 ] || { echo "a cancelled code still signed in ($status)" >&2; exit 1; }
code=$(mk_link)
rm -f "$work/device.cookies"
retry curl -fsS --max-time 10 -c "$work/device.cookies" -X POST "http://localhost:$POCKET_ID_PORT/api/one-time-access-token/$code" >/dev/null
verifier=$(python3 -c "import secrets; print(secrets.token_urlsafe(32))")
challenge=$(python3 -c "import base64,hashlib,sys; print(base64.urlsafe_b64encode(hashlib.sha256(sys.argv[1].encode()).digest()).rstrip(b'=').decode())" "$verifier")
redirect=http://127.0.0.1:59871/callback
loc() { curl -s --max-time 10 -o /dev/null -w '%{redirect_url}' "$@"; }
idp=$(loc "$base/.p2/core/v1/auth/authorize?response_type=code&redirect_uri=$redirect&state=s&code_challenge=$challenge&code_challenge_method=S256&client_hint=Harmony+desktop")
back=$(loc "$(loc -b "$work/device.cookies" "$idp")")
case "$back" in "$redirect"?code=*) ;; *) echo "login with a code did not reach the callback: $back" >&2; exit 1;; esac
echo "ok: a new device signed in with a code and no passkey; a cancelled code is used up"
in_dev -w /src -e HARMONY_STACK_SERVER="$base" -e HARMONY_STACK_ROOT=/data/harmony-desktop "$IMAGE" \
    cargo test -p harmony-desktop real::stack -- --ignored --nocapture --test-threads=1
echo "desktop smoke test passed"
