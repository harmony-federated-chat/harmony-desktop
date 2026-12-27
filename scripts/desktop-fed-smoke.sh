#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# End-to-end check of the desktop client across two servers (the stacks of scripts/fed.sh):
# alice is enrolled on a.localhost, bob on b.localhost (Pocket ID one-time access token, then
# the app's own `--enrol`, trusting the test CA through HARMONY_EXTRA_CA_FILE). Alice invites
# bob with an https://a.localhost/invite/<code> link, they chat both ways through RealBackend,
# and bob's backend restarts and finds the community again.
#
# The servers are named with the proxy's port (a.localhost:$FED_SMOKE_PORT, FIDs like
# alice@a.localhost:$FED_SMOKE_PORT), so no host port 443 is needed. The app runs in a container
# on the stacks' network, where a.localhost and b.localhost are aliases of the proxy, which
# listens on that port there too (voice needs the host network: see in_dev). Always tears the stacks down
# unless SMOKE_KEEP is set.
#
# Environment: PODMAN, IMAGE, HARMONY_CACHE, FED_SMOKE_PORT (proxy, host side, for the
# script's own curl calls), FED_SMOKE_PORT_POCKET_A/B, FED_SMOKE_PROJECT, SMOKE_TIMEOUT.

set -euo pipefail

cd "$(dirname "$0")/.."
ROOT=$PWD
# The harmony repository (server stack, scripts/fed.sh): a sibling checkout unless CORE_DIR says
# otherwise; its web client comes from the harmony-web checkout next to it (WEB_DIR).
CORE_DIR=$(cd "${CORE_DIR:-../harmony}" && pwd)
export WEB_DIR=${WEB_DIR:-$CORE_DIR/../harmony-web}
PODMAN=${PODMAN:-$(command -v podman >/dev/null 2>&1 && echo podman || echo distrobox-host-exec podman)}
IMAGE=${IMAGE:-localhost/harmony-desktop-dev}
TARGET_VOL=${HARMONY_CACHE:-harmony-cargo-target}
TIMEOUT=${SMOKE_TIMEOUT:-300}
PORT=${FED_SMOKE_PORT:-20043}
PA=${FED_SMOKE_PORT_POCKET_A:-20010}
PB=${FED_SMOKE_PORT_POCKET_B:-20011}

workdir=$(mktemp -d)
chmod 755 "$workdir"
export FED_DIR=$workdir/fed
export FED_PROJECT=${FED_SMOKE_PROJECT:-harmony-desktop-fed-smoke}
export FED_HTTPS_PORT=$PORT POCKET_ID_A_PORT=$PA POCKET_ID_B_PORT=$PB FED_CACHE_TTL_SECS=3600
# Each server's voice media port, published on the host (the SFU advertises 127.0.0.1:<port>).
export FED_SFU_A_PORT=${FED_SMOKE_SFU_A_PORT:-20082} FED_SFU_B_PORT=${FED_SMOKE_SFU_B_PORT:-20083}
export PODMAN
# Firefox never uses loopback ICE candidates: offer the host's LAN address too.
if [ -n "${FED_SMOKE_MIXED_WEB:-}" ] && [ "${FED_SMOKE_MIXED_BROWSER:-firefox}" = firefox ] && [ -z "${FED_VOICE_PUBLIC_IPS:-}" ]; then
    lan=$(ip -4 -o route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p')
    export FED_VOICE_PUBLIC_IPS=127.0.0.1${lan:+,$lan}
fi
fed() { "$CORE_DIR/scripts/fed.sh" "$@"; }

cleanup() {
    status=$?
    [ "$status" -ne 0 ] && { echo "desktop federation smoke failed; logs follow" >&2; fed logs --tail 40 >&2 || true; }
    if [ -z "${SMOKE_KEEP:-}" ]; then
        fed destroy >/dev/null 2>&1 || true
        rm -rf "$workdir"
    else
        echo "SMOKE_KEEP set: stacks $FED_PROJECT left running, files in $workdir" >&2
    fi
    exit "$status"
}
trap cleanup EXIT

die() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "ok: $*"; }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
cu() {
    curl -sS --max-time 20 --cacert "$FED_DIR/ca.pem" \
        --connect-to "a.localhost:$PORT:127.0.0.1:$PORT" --connect-to "b.localhost:$PORT:127.0.0.1:$PORT" "$@"
}
location() { cu -o /dev/null -w '%{redirect_url}' "$@"; }
wait_for() {
    local what=$1; shift
    local deadline=$((SECONDS + TIMEOUT))
    until "$@" >/dev/null 2>&1; do
        [ "$SECONDS" -lt "$deadline" ] || die "timed out waiting for $what"
        sleep 2
    done
    ok "$what"
}

fed up >/dev/null
wait_for "A answers /readyz" cu -f https://a.localhost:$PORT/readyz
wait_for "B answers /readyz" cu -f https://b.localhost:$PORT/readyz
port_of() { [ "$1" = a ] && echo "$PA" || echo "$PB"; }
key_of() { sed -n "s/^POCKET_ID_API_KEY_$(echo "$1" | tr a-z A-Z)=//p" "$FED_DIR/env"; }
pid_api() { curl -fsS --max-time 10 -H "X-API-KEY: $(key_of "$1")" "http://localhost:$(port_of "$1")/api/$2"; }
pid_post() { curl -fsS --max-time 10 -X "$2" -H "Content-Type: application/json" -H "X-API-KEY: $(key_of "$1")" -d "$4" "http://localhost:$(port_of "$1")/api/$3"; }
sql() { fed compose exec -T "postgres-$1" psql -U harmony -d harmony -tA -c "$2"; }
log_has() { fed logs "harmony-$1" 2>&1 | grep -q "$2"; }
for s in a b; do
    wait_for "Pocket ID $s is up" curl -fsS "http://localhost:$(port_of $s)/.well-known/openid-configuration"
    # The log line can be lost with the journald log driver: ask Pocket ID instead.
    wait_for "server $s set Pocket ID up" pid_api "$s" oidc/clients/harmony/scim-service-provider
done

# A user, synced to its server, logged in the way a browser would. Prints the HSAT.
login_user() { # stack, username
    local s=$1 name=$2 id provider base jar otp verifier challenge redirect idp cb back code_
    base=https://$s.localhost:$PORT
    id=$(pid_post "$s" POST users "{\"username\":\"$name\",\"email\":\"$name@example.org\",\"emailVerified\":true,\"firstName\":\"${name^}\",\"lastName\":\"Fed\",\"displayName\":\"${name^} Fed\",\"isAdmin\":false}" | json "d['id']")
    provider=$(pid_api "$s" oidc/clients/harmony/scim-service-provider | json "d['id']")
    curl -fsS --max-time 60 -X POST -H "X-API-KEY: $(key_of "$s")" "http://localhost:$(port_of "$s")/api/scim/service-provider/$provider/sync" >/dev/null
    local deadline=$((SECONDS + TIMEOUT))
    until [ "$(sql "$s" "SELECT count(*) FROM actors WHERE external_id = '$id' AND active" | tr -d '[:space:]')" = 1 ]; do
        [ "$SECONDS" -lt "$deadline" ] || die "no actor for $name on $s"; sleep 2
    done
    jar=$workdir/cookies-$s
    otp=$(pid_post "$s" POST "users/$id/one-time-access-token" '{"ttl":"5m"}' | json "d['token']")
    curl -fsS --max-time 10 -c "$jar" -X POST "http://localhost:$(port_of "$s")/api/one-time-access-token/$otp" >/dev/null
    verifier=$(python3 -c "import secrets; print(secrets.token_urlsafe(32))")
    challenge=$(python3 -c "import base64,hashlib,sys; print(base64.urlsafe_b64encode(hashlib.sha256(sys.argv[1].encode()).digest()).rstrip(b'=').decode())" "$verifier")
    redirect=http://127.0.0.1:59871/callback
    idp=$(location "$base/.p2/core/v1/auth/authorize?response_type=code&redirect_uri=$redirect&state=d&code_challenge=$challenge&code_challenge_method=S256&client_hint=Harmony+desktop")
    cb=$(location -b "$jar" "$idp")
    back=$(location "$cb")
    code_=$(python3 -c "import sys,urllib.parse; print(urllib.parse.parse_qs(urllib.parse.urlsplit(sys.argv[1]).query)['code'][0])" "$back")
    cu -f -X POST "$base/.p2/core/v1/auth/token" --data-urlencode grant_type=authorization_code \
        --data-urlencode "code=$code_" --data-urlencode "redirect_uri=$redirect" --data-urlencode "code_verifier=$verifier" | json "d['access_token']"
}

mkdir -p "$workdir/data"
chmod 777 "$workdir/data"
in_dev() {
    # The host network: the SFUs advertise 127.0.0.1 and a published port, which the app must reach
    # (voice across the servers); a.localhost and b.localhost are the proxy's published port.
    $PODMAN run --rm --network host --add-host a.localhost:127.0.0.1 --add-host b.localhost:127.0.0.1 \
        --security-opt label=disable \
        -v "$ROOT":/src -v "$CORE_DIR":/harmony:ro -v "$PWD/containers/cargo-local.toml":/usr/local/cargo/config.toml:ro \
        -v harmony-cargo-registry:/usr/local/cargo/registry \
        -v "$TARGET_VOL":/cache/target -v "$workdir/data":/data -v "$FED_DIR":/fed:ro \
        -e CARGO_TARGET_DIR=/cache/target -e XDG_DATA_HOME=/data -e HARMONY_EXTRA_CA_FILE=/fed/ca.pem \
        -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 -e CARGO_INCREMENTAL=0 \
        -w /src "$@"
}
in_dev "$IMAGE" cargo build -p harmony-desktop
alice_hsat=$(login_user a alice)
bob_hsat=$(login_user b bob)
in_dev -e HARMONY_HSAT="$alice_hsat" "$IMAGE" /cache/target/debug/harmony-desktop --enrol --profile alice --server https://a.localhost:$PORT
in_dev -e HARMONY_HSAT="$bob_hsat" "$IMAGE" /cache/target/debug/harmony-desktop --enrol --profile bob --server https://b.localhost:$PORT
ok "alice is enrolled on A and bob on B"
# FED_SMOKE_ONLY_MIXED=1 skips this and runs only the mixed web room below.
[ -n "${FED_SMOKE_ONLY_MIXED:-}" ] || in_dev -e HARMONY_STACK_ROOT=/data/harmony-desktop -e HARMONY_FED_SERVER_A=https://a.localhost:$PORT \
    -e HARMONY_FED_SERVER_B=https://b.localhost:$PORT "$IMAGE" \
    cargo test -p harmony-desktop real::fedstack::bob_on_b_joins_alices_community_on_a -- --ignored --nocapture

# FED_SMOKE_MIXED_WEB=1: a web user of A and bob (desktop, B) in one voice channel. The web side is
# harmony-web's e2e-fed/mixed.spec.ts in Playwright's container, run at the same time as the
# desktop side; they hand each other files in $workdir/mixed (the invite link, "bob-in", "web-done").
# FED_SMOKE_MIXED_WEB=screen: bob shares his screen and its sound instead (e2e-fed/mixed-screen.spec.ts),
# watched in FED_SMOKE_MIXED_BROWSER (firefox or chromium, default firefox) for MIXED_ROUNDS shares
# of MIXED_SECONDS each; the measurements are in web.log and copied to FED_SMOKE_MIXED_OUT if set.
# By default 2 shares of 15 s, so that sharing again after stopping is checked too, and 15 s of the
# web user's screen at bob. Before a release, run it with FED_SMOKE_MIXED_FULL=1: 5 shares of 30 s,
# and 30 s the other way. MIXED_ROUNDS and MIXED_SECONDS override either.
if [ -n "${FED_SMOKE_MIXED_WEB:-}" ]; then
    if [ "$FED_SMOKE_MIXED_WEB" = screen ]; then
        spec=e2e-fed/mixed-screen.spec.ts project=${FED_SMOKE_MIXED_BROWSER:-firefox}
        if [ -n "${FED_SMOKE_MIXED_FULL:-}" ]; then rounds=5 seconds=30; else rounds=2 seconds=15; fi
        rounds=${MIXED_ROUNDS:-$rounds} seconds=${MIXED_SECONDS:-$seconds}
        desktop_test=bob_on_b_shares_his_screen_with_a_web_user_of_a
    else
        spec=e2e-fed/mixed.spec.ts project=chromium desktop_test=bob_on_b_is_in_a_voice_channel_with_a_web_user_of_a
    fi
    web=$(cd "$WEB_DIR" && pwd)
    pw=$(sed -n 's/.*"@playwright\/test": "\([0-9.]*\)".*/\1/p' "$web/package.json")
    mkdir -p "$workdir/mixed" && chmod 777 "$workdir/mixed"
    id=$(pid_post a POST users '{"username":"axel","email":"axel@example.org","emailVerified":true,"firstName":"axel","lastName":"Test","displayName":"axel Test","isAdmin":false}' | json "d['id']")
    provider=$(pid_api a oidc/clients/harmony/scim-service-provider | json "d['id']")
    curl -fsS --max-time 60 -X POST -H "X-API-KEY: $(key_of a)" "http://localhost:$(port_of a)/api/scim/service-provider/$provider/sync" >/dev/null
    wait_for "an actor for axel" test "$(sql a "SELECT count(*) FROM actors WHERE external_id = '$id' AND active" | tr -d '[:space:]')" = 1
    $PODMAN run --rm -v "$web":/app:Z -v harmony-web-npm:/root/.npm -w /app docker.io/library/node:26-bookworm-slim \
        npm ci --no-audit --no-fund --silent
    $PODMAN run --rm --network host --ipc host --security-opt label=disable -v "$web":/app -v "$workdir/mixed":/mixed -w /app \
        -e FED_PORT="$PORT" -e FED_USERS="{\"axel\":{\"id\":\"$id\",\"stack\":\"a\"}}" \
        -e FED_POCKET_A="http://localhost:$PA" -e FED_POCKET_B="http://localhost:$PB" -e FED_KEY_A="$(key_of a)" -e FED_KEY_B="$(key_of b)" \
        -e FED_TURN_PORT=0 -e MIXED_DIR=/mixed -e CI=1 -e MIXED_ROUNDS="${rounds:-}" -e MIXED_SECONDS="${seconds:-}" \
        "mcr.microsoft.com/playwright:v$pw-noble" \
        npx playwright test -c playwright.fed.config.ts --project="$project" "$spec" > "$workdir/web.log" 2>&1 &
    web_pid=$!
    status=0
    in_dev -e HARMONY_STACK_ROOT=/data/harmony-desktop -e HARMONY_FED_SERVER_B=https://b.localhost:$PORT -e HARMONY_MIXED_DIR=/mixed -e HARMONY_MIXED_SECONDS="${seconds:-}" \
        -v "$workdir/mixed":/mixed "$IMAGE" \
        cargo test -p harmony-desktop "$desktop_test" -- --ignored --nocapture || status=$?
    wait "$web_pid" || status=$?
    [ -z "${FED_SMOKE_MIXED_OUT:-}" ] || cp "$workdir/web.log" "$workdir"/mixed/result-* "$FED_SMOKE_MIXED_OUT"/ 2>/dev/null || true
    tail -15 "$workdir/web.log"
    [ "$status" -eq 0 ] || die "the mixed web and desktop room failed"
    ok "a web user of A and a desktop user of B hear each other"
fi
echo "desktop federation smoke test passed"
