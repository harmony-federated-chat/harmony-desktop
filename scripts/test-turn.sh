#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Runs the given tests next to a coturn container and a throwaway PostgreSQL, for the media
# engine's network tests (TURN relay over UDP, TCP and TLS, STUN, ICE-TCP to the SFU):
#   make test-turn T="-p harmony-media --test engine_net"
#
# coturn runs as the spec asks (REST credentials from a shared secret, harmony-voice §5.3) with a
# TLS listener whose certificate comes from a throwaway CA. The test container shares coturn's
# network namespace, so the SFU and the engines on 127.0.0.1 are reachable for the relay
# (--allow-loopback-peers; only in this test, a real deployment denies loopback). The tests read:
#   HARMONY_TEST_TURN_SECRET  coturn's static-auth-secret
#   HARMONY_TEST_TURN_HOST    127.0.0.1 (3478 UDP/TCP, 5349 TLS)
#   HARMONY_TEST_TURN_CA      the CA certificate (PEM) the TLS listener's certificate chains to
#   HARMONY_TEST_DATABASE_URL the PostgreSQL for the desktop's server tests
#
# Environment: PODMAN, IMAGE, HARMONY_CACHE, CORE_DIR, COTURN_IMAGE, T (cargo test arguments).

set -euo pipefail

cd "$(dirname "$0")/.."
PODMAN=${PODMAN:-podman}
IMAGE=${IMAGE:-localhost/harmony-desktop-dev}
TARGET_VOL=${HARMONY_CACHE:-harmony-cargo-target}
CORE_DIR=$(cd "${CORE_DIR:-../harmony}" && pwd)
COTURN=${COTURN_IMAGE:-docker.io/coturn/coturn:latest}
NAME=harmony-test-turn-$$
NET=$NAME-net
SECRET=$(openssl rand -hex 16)
certs=$(mktemp -d)

cleanup() {
    $PODMAN rm -f -v "$NAME" "$NAME-pg" >/dev/null 2>&1 || true
    $PODMAN network rm "$NET" >/dev/null 2>&1 || true
    rm -rf "$certs"
}
trap cleanup EXIT

# A CA and a server certificate for 127.0.0.1 and localhost.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
    -subj /CN=harmony-test-ca -keyout "$certs/ca.key" -out "$certs/ca.pem" 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=localhost \
    -keyout "$certs/turn.key" -out "$certs/turn.csr" 2>/dev/null
printf 'subjectAltName=IP:127.0.0.1,DNS:localhost\nbasicConstraints=CA:FALSE\n' > "$certs/ext"
openssl x509 -req -in "$certs/turn.csr" -CA "$certs/ca.pem" -CAkey "$certs/ca.key" \
    -CAcreateserial -days 2 -extfile "$certs/ext" -out "$certs/turn.pem" 2>/dev/null
# coturn runs as nobody: the directory from mktemp is 0700.
chmod 755 "$certs"; chmod 644 "$certs"/*

$PODMAN network create "$NET" >/dev/null
$PODMAN run -d --tmpfs /var/lib/postgresql/data:size=1m -e PGDATA=/var/lib/pgdata --name "$NAME-pg" --network "$NET" -e POSTGRES_PASSWORD=test \
    docker.io/library/postgres:17 -c max_connections=1000 -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c max_wal_size=128MB >/dev/null
$PODMAN run -d --name "$NAME" --network "$NET" -v "$certs":/certs:ro,Z --tmpfs /var/lib/coturn --entrypoint turnserver \
    "$COTURN" \
    --use-auth-secret --static-auth-secret="$SECRET" --realm=harmony.test \
    --listening-port=3478 --tls-listening-port=5349 --cert=/certs/turn.pem --pkey=/certs/turn.key \
    --min-port=49160 --max-port=49400 --fingerprint --no-multicast-peers \
    --allow-loopback-peers  --log-file=stdout >/dev/null
until $PODMAN exec "$NAME-pg" pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done

# --network container: has no DNS for the database's name: pass its address.
pg=$($PODMAN inspect -f "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}" "$NAME-pg")
$PODMAN run --rm -v "$PWD":/src:Z --security-opt label=disable -v "$CORE_DIR":/harmony:ro \
    -v "$PWD/containers/cargo-local.toml":/usr/local/cargo/config.toml:ro \
    -v "$certs":/certs:ro -v harmony-cargo-registry:/usr/local/cargo/registry \
    -v "$TARGET_VOL":/cache/target -e CARGO_TARGET_DIR=/cache/target \
    -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 -e CARGO_INCREMENTAL=0 \
    ${CARGO_BUILD_JOBS:+-e CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS"} \
    -e HARMONY_TEST_DATABASE_URL="postgres://postgres:test@$pg:5432/postgres" \
    -e HARMONY_TEST_TURN_SECRET="$SECRET" -e HARMONY_TEST_TURN_HOST=127.0.0.1 \
    -e HARMONY_TEST_TURN_CA=/certs/ca.pem \
    -w /src --network "container:$NAME" "$IMAGE" cargo test ${T:-} -- --nocapture
