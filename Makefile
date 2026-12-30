# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# All targets run inside the dev container. Override with PODMAN=docker etc.
PODMAN ?= $(shell command -v podman >/dev/null 2>&1 && echo podman || echo distrobox-host-exec podman)
IMAGE  := localhost/harmony-desktop-dev
# One cargo cache volume for every checkout and worktree, shared with the core. Its
# scripts/cargo-cache.sh (around each cargo step, $(CACHE)) lets one step at a time use it, removes
# it at CACHE_MAX_GB and rebuilds what another checkout built. A queue that runs builds side by side gives each place its own with HARMONY_CACHE.
# CARGO_TARGET_VOL is not taken from outside: every new name would be another cache that nothing removes.
override CARGO_TARGET_VOL := $(or $(HARMONY_CACHE),harmony-cargo-target)
CACHE_MAX_GB ?= 30
CACHE = $(if $(wildcard $(CORE_DIR)/scripts/cargo-cache.sh),PODMAN="$(PODMAN)" IMAGE="$(IMAGE)" CACHE_MAX_GB="$(CACHE_MAX_GB)" \
	"$(CORE_DIR)/scripts/cargo-cache.sh" $(CARGO_TARGET_VOL) desktop="$(CURDIR)" desktop-core="$(CORE_DIR)" --,\
	$(warning $(CORE_DIR) has no scripts/cargo-cache.sh: the cargo cache is not checked))
# The test databases are thrown away. Their files are in the
# container and go with it; the volume that the image declares, and that would stay behind, is a
# tmpfs nobody uses.
PG_DATA = --tmpfs /var/lib/postgresql/data:size=1m -e PGDATA=/var/lib/pgdata
# No debug info and no incremental builds, as in CI: faster, and a much smaller cache.
CARGO_ENV ?= -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 -e CARGO_INCREMENTAL=0
# The harmony repository (libraries and server), mounted read-only at /harmony. The container's
# cargo config (containers/cargo-local.toml) points the harmony crates at it.
CORE_DIR ?= $(abspath $(CURDIR)/../harmony)
# In a git worktree, .git points into the main repo's git dir. Mounting that dir at the same path
# lets tools in the container (reuse) see the repository and its .gitignore. SELinux labelling is
# disabled for those runs so the shared git dir is never relabelled.
GIT_COMMON := $(shell git rev-parse --path-format=absolute --git-common-dir 2>/dev/null)
GIT_MOUNT  := $(if $(filter-out $(CURDIR)/.git,$(GIT_COMMON)),--security-opt label=disable -v "$(GIT_COMMON)":"$(GIT_COMMON)":ro)

CORE_MOUNT = --security-opt label=disable -v "$(CORE_DIR)":/harmony:ro \
	-v "$(CURDIR)/containers/cargo-local.toml":/usr/local/cargo/config.toml:ro
RUN_NET = $(CACHE) $(PODMAN) run --rm -v "$(CURDIR)":/src:Z $(CORE_MOUNT) \
	-v harmony-cargo-registry:/usr/local/cargo/registry \
	-v $(CARGO_TARGET_VOL):/cache/target \
	-e CARGO_TARGET_DIR=/cache/target $(CARGO_ENV) -w /src --network $$net
RUN = $(CACHE) $(PODMAN) run --rm -v "$(CURDIR)":/src:Z $(GIT_MOUNT) $(CORE_MOUNT) \
	-v harmony-cargo-registry:/usr/local/cargo/registry \
	-v $(CARGO_TARGET_VOL):/cache/target \
	-e CARGO_TARGET_DIR=/cache/target $(CARGO_ENV) -w /src $(IMAGE)

.PHONY: windows-image test-windows windows test-turn media-check flatpak appimage desktop-install test-db-only dev-image screenshot fmt lint test check-windows desktop-smoke desktop-fed-smoke check desktop

# When the release builds were made, UTC seconds: built into them, and signed with them, so that
# an installed app knows a newer one. Build all systems of one release with one value:
# `make appimage windows`, or the same BUILD_TIME= for both.
ifndef BUILD_TIME
BUILD_TIME := $(shell date -u +%s)
endif
# The private key that signs updates, outside every repository.
KEY ?= $(HOME)/.config/harmony/update-key
# The signer is built first, then run alone: no network, and of the key's folder nothing but
# what it needs, so that no dependency's build script ever sees the key.
# It is copied out of the cargo cache in the same step: another checkout may build there next.
BUILD_SIGNER = $(RUN) sh -ec 'cargo build -p harmony-desktop --example sign_update && \
	mkdir -p dist/signer && cp /cache/target/debug/examples/sign_update dist/signer/'
SIGNER = /signer/sign_update
RUN_ALONE = $(PODMAN) run --rm --network none --security-opt label=disable \
	-v "$(CURDIR)/dist/signer":/signer:ro
# Printed after a release build: without a built-in key it never looks for updates.
WARN_NO_KEY = @if grep -qF 'PUBLIC_KEYS: &[&str] = &[];' crates/harmony-desktop/src/update/manifest.rs; then \
	printf '\n*** WARNING: PUBLIC_KEYS is empty: this build never updates itself. ***\n\n' >&2; fi

.PHONY: update-key sign-update

# Writes a new private key and prints the public one (for src/update/manifest.rs).
update-key:
	mkdir -p -m 700 "$(dir $(KEY))"
	$(BUILD_SIGNER)
	$(RUN_ALONE) -v "$(abspath $(dir $(KEY)))":/key $(IMAGE) $(SIGNER) keygen "/key/$(notdir $(KEY))"

# Signs built programs: writes update.json and update.json.sig beside the first one, e.g.
#   make sign-update VERSION=1.2.0 FILES="dist/harmony-desktop.exe dist/harmony-desktop-x86_64.AppImage"
sign-update:
	$(BUILD_SIGNER)
	mkdir -p dist
	$(RUN_ALONE) -w /src -v "$(CURDIR)":/src:ro -v "$(CURDIR)/dist":/src/dist \
		-v "$(abspath $(KEY))":/key:ro $(IMAGE) sh -ec 'set -- $(FILES); \
		$(SIGNER) sign /key "$$(cat "$$1.build-time")" "$(VERSION)" "$$@"'

# The Windows cross-build image (mingw-w64 + Wine) is built on top of the dev image.
WIN_IMAGE := localhost/harmony-desktop-win
RUN_WIN = $(subst $(IMAGE),$(WIN_IMAGE),$(RUN))

windows-image:
	$(PODMAN) build -t $(WIN_IMAGE) --build-arg BASE=$(IMAGE) -f containers/windows.Containerfile containers

# The media engine's tests (the backend contract on the Windows backends, codecs, audio processing,
# two engines through the SFU fakes) cross-compiled for Windows and run under Wine, e.g.
#   make test-windows T="-p harmony-media --test windows_contract"
test-windows:
	$(RUN_WIN) /opt/mingw/wine-test.sh $(or $(T),-p harmony-media)

# dist/harmony-desktop.exe: the release desktop for 64-bit Windows (GNU toolchain, mingw-w64),
# with the mingw runtime linked in statically so the .exe needs no DLLs next to it.
windows:
	$(RUN_WIN) sh -ec 'RUSTFLAGS="-C target-feature=+crt-static -C link-arg=-static-libgcc -C link-arg=-static-libstdc++ -C link-arg=-static -C link-arg=-lssp -C link-arg=-ladvapi32 -C link-arg=-lmsvcrt" \
		HARMONY_BUILD_TIME=$(BUILD_TIME) cargo build --release --target x86_64-pc-windows-gnu -p harmony-desktop; \
		mkdir -p dist; cp /cache/target/x86_64-pc-windows-gnu/release/harmony-desktop.exe dist/; \
		echo $(BUILD_TIME) > dist/harmony-desktop.exe.build-time; \
		python3 scripts/check-windows-exe.py dist/harmony-desktop.exe \
			"$$(cargo pkgid -p harmony-desktop | sed "s/.*[#@]//")"'
	$(WARN_NO_KEY)

dev-image:
	$(PODMAN) build -t $(IMAGE) -f containers/dev.Containerfile containers

# A screenshot of the mock app in a virtual display (Xvfb, software rendering), no real server and
# nothing on the host's display. SHOT_OPEN is a HARMONY_MOCK_OPEN hook (e.g. voice-screen,
# voice-screen-closed), SHOT_WINDOW the size, SHOT_DELAY_MS the wait before the
# picture (the debug build is slow). The PNG lands in $(SHOT_OUT) (gitignored dist/).
SHOT_OPEN ?= voice-screen
SHOT_WINDOW ?= 1400x800
SHOT_DELAY_MS ?= 8000
SHOT_OUT ?= dist/screenshot-$(SHOT_OPEN).png
screenshot:
	mkdir -p dist
	$(RUN) sh -ec 'cargo build -p harmony-desktop && \
		HOME=$$(mktemp -d) XDG_RUNTIME_DIR=$$(mktemp -d) HARMONY_DESKTOP_MOCK=1 HARMONY_MOCK_SIGNED_IN=1 \
		HARMONY_MOCK_OPEN=$(SHOT_OPEN) HARMONY_DESKTOP_WINDOW=$(SHOT_WINDOW) \
		HARMONY_DESKTOP_SCREENSHOT=/src/$(SHOT_OUT) HARMONY_DESKTOP_SCREENSHOT_DELAY_MS=$(SHOT_DELAY_MS) \
		xvfb-run -a -s "-screen 0 $(SHOT_WINDOW)x24" "$$CARGO_TARGET_DIR/debug/harmony-desktop"'

fmt:
	$(RUN) cargo fmt --all

lint:
	$(RUN) sh -ec 'cargo fmt --all --check; \
		cargo clippy --workspace --all-targets -- -D warnings; \
		reuse lint'

test:
	$(RUN) cargo test --workspace

# Installs the desktop app for the current user on Linux: the binary from dist/, a desktop entry
# and the app icon. The entry's name matches the window's app id, which is how Wayland desktops
# find the icon (a window cannot set its own icon there).
desktop-install: desktop
	install -Dm755 dist/harmony-desktop $(HOME)/.local/bin/harmony-desktop
	install -Dm644 packaging/linux/harmony-desktop.desktop $(HOME)/.local/share/applications/harmony-desktop.desktop
	install -Dm644 crates/harmony-desktop/assets/brand/icon-round.svg $(HOME)/.local/share/icons/hicolor/scalable/apps/harmony-desktop.svg
	-update-desktop-database $(HOME)/.local/share/applications >/dev/null 2>&1
	# A stale icon cache hides a new or changed icon; KDE also keeps its own rendered copy.
	-gtk-update-icon-cache -f -t $(HOME)/.local/share/icons/hicolor >/dev/null 2>&1
	-rm -f $(HOME)/.cache/icon-cache.kcache

# Runs only the given tests against a throwaway PostgreSQL, e.g.
#   make test-db-only T="-p harmony-desktop real::tests::roles"
test-db-only:
	@set -e; \
	net=harmony-testdb-$$$$; pg=$$net-pg; \
	trap '$(PODMAN) rm -f -v $$pg >/dev/null 2>&1; $(PODMAN) network rm $$net >/dev/null 2>&1' EXIT; \
	$(PODMAN) network create $$net >/dev/null; \
	$(PODMAN) run -d --name $$pg --network $$net -e POSTGRES_PASSWORD=test \
		$(PG_DATA) \
		docker.io/library/postgres:17 -c max_connections=1000 -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c max_wal_size=128MB >/dev/null; \
	until $(PODMAN) exec $$pg pg_isready -U postgres >/dev/null 2>&1; do sleep 1; done; \
	$(RUN_NET) -e HARMONY_TEST_DATABASE_URL=postgres://postgres:test@$$pg:5432/postgres \
		$(IMAGE) cargo test $(T) -- --nocapture

# Runs only the given tests next to a coturn container (TLS too) and a throwaway PostgreSQL: the
# media engine's TURN, STUN and ICE-TCP tests, e.g.
#   make test-turn T="-p harmony-media --test engine_net"
test-turn:
	$(CACHE) env PODMAN="$(PODMAN)" IMAGE="$(IMAGE)" HARMONY_CACHE="$(CARGO_TARGET_VOL)" CORE_DIR="$(CORE_DIR)" T="$(T)" scripts/test-turn.sh

# The desktop client against the compose stack, two users chatting through the real backend.
desktop-smoke:
	$(CACHE) env PODMAN="$(PODMAN)" IMAGE="$(IMAGE)" HARMONY_CACHE="$(CARGO_TARGET_VOL)" CORE_DIR="$(CORE_DIR)" scripts/desktop-smoke.sh

# The desktop client across the two federated stacks: a foreign invite link, chat both ways.
desktop-fed-smoke:
	$(CACHE) env PODMAN="$(PODMAN)" IMAGE="$(IMAGE)" HARMONY_CACHE="$(CARGO_TARGET_VOL)" CORE_DIR="$(CORE_DIR)" scripts/desktop-fed-smoke.sh

# Release build of the desktop client into dist/ (gitignored). It links dynamically against
# the container's older glibc, so it runs on a current Fedora host.
desktop:
	mkdir -p dist
	$(RUN) sh -ec 'HARMONY_BUILD_TIME=$(BUILD_TIME) cargo build --release -p harmony-desktop && \
		cp "$$CARGO_TARGET_DIR/release/harmony-desktop" dist/ && \
		echo $(BUILD_TIME) > dist/harmony-desktop.build-time'
	$(WARN_NO_KEY)

# The manual check of the media engine's real devices (microphone and speakers, the Camera and
# ScreenCast portals): builds the example into dist/; run it on the desktop, not in a container:
#   dist/media_check [audio|camera|screen]
media-check:
	mkdir -p dist
	$(RUN) sh -ec 'cargo build --release -p harmony-media --example media_check && cp "$$CARGO_TARGET_DIR/release/examples/media_check" dist/'

# Portability: the clients must still compile for Windows (mingw, no Windows SDK needed).
# macOS can't be checked here (no Apple SDK); see docs/portability.md.
# Needs the Windows image (make windows-image): libvpx and AudioProcessing build for mingw there.
check-windows:
	$(RUN_WIN) cargo check -p harmony-desktop -p harmony-media --target x86_64-pc-windows-gnu

check: lint test check-windows

# Packages of the release binary (dist/harmony-desktop, built first) for the beta; both are built
# in containers and land in dist/. CI runs these same targets on v* tags.
# The Flatpak build needs --privileged (bubblewrap); its runtime and build cache live in volumes.
flatpak: desktop
	$(PODMAN) build -t localhost/harmony-flatpak -f containers/flatpak.Containerfile containers
	$(PODMAN) run --rm --privileged -v "$(CURDIR)":/src:Z \
		-v harmony-flatpak-data:/var/lib/flatpak -v harmony-flatpak-cache:/cache \
		localhost/harmony-flatpak /src/scripts/build-flatpak.sh
	cp dist/harmony-desktop.build-time dist/harmony-desktop.flatpak.build-time
	$(WARN_NO_KEY)

appimage: desktop
	$(PODMAN) build -t localhost/harmony-appimage -f containers/appimage.Containerfile containers
	$(PODMAN) run --rm -v "$(CURDIR)":/src:Z localhost/harmony-appimage /src/scripts/build-appimage.sh
	cp dist/harmony-desktop.build-time dist/harmony-desktop-x86_64.AppImage.build-time
	$(WARN_NO_KEY)
