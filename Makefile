# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# All targets run inside the dev container. Override with PODMAN=docker etc.
PODMAN ?= $(shell command -v podman >/dev/null 2>&1 && echo podman || echo distrobox-host-exec podman)
IMAGE  := localhost/harmony-dev
# Separate target caches let parallel worktrees build without blocking each other.
CARGO_TARGET_VOL ?= harmony-cargo-target
# In a git worktree, .git points into the main repo's git dir. Mounting that dir at the same path
# lets tools in the container (reuse) see the repository and its .gitignore. SELinux labelling is
# disabled for those runs so the shared git dir is never relabelled.
GIT_COMMON := $(shell git rev-parse --path-format=absolute --git-common-dir 2>/dev/null)
GIT_MOUNT  := $(if $(filter-out $(CURDIR)/.git,$(GIT_COMMON)),--security-opt label=disable -v "$(GIT_COMMON)":"$(GIT_COMMON)":ro)

RUN_NET = $(PODMAN) run --rm -v "$(CURDIR)":/src:Z \
	-v harmony-cargo-registry:/usr/local/cargo/registry \
	-v $(CARGO_TARGET_VOL):/cache/target \
	-e CARGO_TARGET_DIR=/cache/target -w /src --network $$net
RUN = $(PODMAN) run --rm -v "$(CURDIR)":/src:Z $(GIT_MOUNT) \
	-v harmony-cargo-registry:/usr/local/cargo/registry \
	-v $(CARGO_TARGET_VOL):/cache/target \
	-e CARGO_TARGET_DIR=/cache/target -w /src $(IMAGE)

.PHONY: desktop-install test-db-only dev-image fmt lint test test-db build check-windows image smoke desktop-smoke desktop-fed-smoke check interop desktop fed-up fed-down fed-smoke

dev-image:
	$(PODMAN) build -t $(IMAGE) -f containers/dev.Containerfile containers

fmt:
	$(RUN) cargo fmt --all

lint:
	$(RUN) sh -ec 'cargo fmt --all --check; \
		cargo clippy --workspace --all-targets -- -D warnings; \
		reuse lint'

test:
	$(RUN) sh -ec 'cargo test --workspace; \
		cd web && npm ci && npm run check && npm test'

build:
	$(RUN) sh -ec 'cargo build --workspace; \
		cargo build -p harmony-wasm --target wasm32-unknown-unknown; \
		cargo build -p harmony-e2ee --target wasm32-unknown-unknown; \
		cd web && npm ci && npm run build'

# Runs the database-backed tests against a throwaway Postgres container.
test-db:
	@set -e; \
	net=harmony-testdb-$$$$; pg=$$net-pg; \
	trap '$(PODMAN) rm -f $$pg >/dev/null 2>&1; $(PODMAN) network rm $$net >/dev/null 2>&1' EXIT; \
	$(PODMAN) network create $$net >/dev/null; \
	$(PODMAN) run -d --name $$pg --network $$net -e POSTGRES_PASSWORD=test \
		docker.io/library/postgres:17 -c max_connections=400 >/dev/null; \
	until $(PODMAN) exec $$pg pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done; \
	$(RUN_NET) -e HARMONY_TEST_DATABASE_URL=postgres://postgres:test@$$pg:5432/postgres \
		$(IMAGE) sh -ec 'cargo test -p harmony-server --test readyz --test repo --test idp_store --test scim --test idcert --test server_identity \
			--test bots --test chat_communities --test chat_messages --test chat_mls --test chat_approval --test chat_misc --test invite_signup --test chat_dm_invites --test chat_dm_requests --test chat_read_receipts --test chat_personas --test chat_moderation --test chat_profiles --test chat_expressions --test chat_threads --test chat_status --test chat_integrations --test chat_push \
			--test sessions_repo --test oidc_login --test federation --test federation_client --test continuity \
			--test chat_federation --test admin --test services --test personas --test keymaterial --test migration -- --nocapture; \
			HARMONY_TEST_PORTED=1 cargo test -p harmony-server --test continuity -- --nocapture; \
			cargo test -p harmony-client --test chat_e2e --test chat_federation_e2e --test chat_federation_ported_e2e --test bots_devices_e2e --test services --test personas --test migration -- --nocapture; \
			cargo test -p harmony-desktop real::tests -- --nocapture'

# Installs the desktop app for the current user on Linux: the binary from dist/, a desktop entry
# and the app icon. The entry's name matches the window's app id, which is how Wayland desktops
# find the icon (a window cannot set its own icon there).
desktop-install: desktop
	install -Dm755 dist/harmony-desktop $(HOME)/.local/bin/harmony-desktop
	install -Dm644 packaging/linux/harmony-desktop.desktop $(HOME)/.local/share/applications/harmony-desktop.desktop
	install -Dm644 assets/brand/icon-round.svg $(HOME)/.local/share/icons/hicolor/scalable/apps/harmony-desktop.svg
	-update-desktop-database $(HOME)/.local/share/applications >/dev/null 2>&1
	# A stale icon cache hides a new or changed icon; KDE also keeps its own rendered copy.
	-gtk-update-icon-cache -f -t $(HOME)/.local/share/icons/hicolor >/dev/null 2>&1
	-rm -f $(HOME)/.cache/icon-cache.kcache

# Runs only the given tests against a throwaway PostgreSQL, e.g.
#   make test-db-only T="-p harmony-desktop real::tests::roles"
#   make test-db-only T="-p harmony-client --test chat_federation_e2e an_actor_of_another"
test-db-only:
	@set -e; \
	net=harmony-testdb-$$$$; pg=$$net-pg; \
	trap '$(PODMAN) rm -f $$pg >/dev/null 2>&1; $(PODMAN) network rm $$net >/dev/null 2>&1' EXIT; \
	$(PODMAN) network create $$net >/dev/null; \
	$(PODMAN) run -d --name $$pg --network $$net -e POSTGRES_PASSWORD=test \
		docker.io/library/postgres:17 -c max_connections=400 >/dev/null; \
	until $(PODMAN) exec $$pg pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done; \
	$(RUN_NET) -e HARMONY_TEST_DATABASE_URL=postgres://postgres:test@$$pg:5432/postgres \
		$(IMAGE) cargo test $(T) -- --nocapture

# Builds the server container image (Docker format keeps HEALTHCHECK).
image:
	$(PODMAN) build --format docker -t localhost/harmony-server:dev -f Containerfile .

# End-to-end test of the compose stack.
smoke:
	PODMAN="$(PODMAN)" scripts/smoke.sh

# The desktop client against the compose stack, two users chatting through the real backend.
desktop-smoke:
	PODMAN="$(PODMAN)" IMAGE="$(IMAGE)" CARGO_TARGET_VOL="$(CARGO_TARGET_VOL)" scripts/desktop-smoke.sh

# The desktop client across the two federated stacks: a foreign invite link, chat both ways.
desktop-fed-smoke:
	PODMAN="$(PODMAN)" IMAGE="$(IMAGE)" CARGO_TARGET_VOL="$(CARGO_TARGET_VOL)" scripts/desktop-fed-smoke.sh

# Two full stacks (a.localhost, b.localhost) with a private test CA, to try and test
# federation; see docs/federation-testing.md. Needs port 443 unless FED_HTTPS_PORT is set.
fed-up:
	PODMAN="$(PODMAN)" scripts/fed.sh up

fed-down:
	PODMAN="$(PODMAN)" scripts/fed.sh down

# End-to-end test of federation between the two stacks (brings them up on spare ports
# and always tears them down).
fed-smoke:
	$(RUN) cargo build -p harmony-client --example fed_probe
	PODMAN="$(PODMAN)" IMAGE="$(IMAGE)" FED_PROBE_VOL="$(CARGO_TARGET_VOL)" scripts/fed-smoke.sh

# Release build of the desktop client into dist/ (gitignored). It links dynamically against
# the container's older glibc, so it runs on a current Fedora host.
desktop:
	mkdir -p dist
	$(RUN) sh -ec 'cargo build --release -p harmony-desktop && cp "$$CARGO_TARGET_DIR/release/harmony-desktop" dist/'

# Interop tests against the polyproto-rs reference SDK (crate outside the workspace, its own
# lockfile; fetches crates from crates.io). Not part of `check`.
interop:
	$(RUN) sh -ec 'cd interop/polyproto-rs && cargo test $(INTEROP_ARGS)'

# Portability: the clients must still compile for Windows (mingw, no Windows SDK needed).
# macOS can't be checked here (no Apple SDK); see docs/portability.md.
check-windows:
	$(RUN) cargo check -p harmony-desktop -p harmony-client --target x86_64-pc-windows-gnu

check: lint test test-db build check-windows
