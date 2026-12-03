# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# All targets run inside the dev container. Override with PODMAN=docker etc.
PODMAN ?= $(shell command -v podman >/dev/null 2>&1 && echo podman || echo distrobox-host-exec podman)
IMAGE  := localhost/harmony-dev

RUN = $(PODMAN) run --rm -v "$(CURDIR)":/src:Z \
	-v harmony-cargo-registry:/usr/local/cargo/registry \
	-v harmony-cargo-target:/cache/target \
	-e CARGO_TARGET_DIR=/cache/target -w /src $(IMAGE)

.PHONY: dev-image fmt lint test build check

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
		cd web && npm ci && npm run build'

check: lint test build
