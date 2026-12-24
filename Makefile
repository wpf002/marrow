SHELL := /bin/bash
.DEFAULT_GOAL := help

LOADER := target/x86_64-unknown-uefi/release/boot.efi
KERNEL := target/x86_64-unknown-none/release/kernel
IMAGE  := build/marrow.img

# The kernel with the guest tests has its own target directory, so neither build replaces the other.
GUEST_TEST_TARGET := target/guest-tests
GUEST_TEST_KERNEL := $(GUEST_TEST_TARGET)/x86_64-unknown-none/release/kernel
GUEST_TEST_IMAGE  := build/marrow-guest-tests.img
# How a kernel with the guest tests finds out which one to run. The released kernel must not have it.
GUEST_TEST_MARKER := opt/org.marrowos/test

.PHONY: help build iso guest-test-iso check-released-kernel run test check clean

help: ## List targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/'

build: ## Compile the loader and the kernel in release mode
	cargo build --release --package boot --target x86_64-unknown-uefi
	cargo build --release --package kernel --target x86_64-unknown-none

iso: build ## Write the bootable disk image build/marrow.img
	cargo xtask image --loader "$(LOADER)" --kernel "$(KERNEL)" --out "$(IMAGE)"

guest-test-iso: build ## Write the disk image that contains the guest tests
	cargo build --release --package kernel --target x86_64-unknown-none \
		--features guest-tests --target-dir "$(GUEST_TEST_TARGET)"
	cargo xtask image --loader "$(LOADER)" --kernel "$(GUEST_TEST_KERNEL)" --out "$(GUEST_TEST_IMAGE)"

# Finding the marker in the other kernel shows that the search works.
check-released-kernel: iso guest-test-iso
	grep -qF "$(GUEST_TEST_MARKER)" "$(GUEST_TEST_KERNEL)"
	! grep -qF "$(GUEST_TEST_MARKER)" "$(KERNEL)"

run: iso ## Boot the image in a QEMU window with serial on stdio
	cargo xtask run --image "$(IMAGE)"

test: ## Run the host unit tests, then boot both images in headless QEMU
	cargo test --workspace
	@$(MAKE) check-released-kernel
	cargo xtask test --image "$(IMAGE)" --guest-test-image "$(GUEST_TEST_IMAGE)"

check: ## Check formatting and lints for host and target packages
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo clippy --package boot --target x86_64-unknown-uefi -- -D warnings
	cargo clippy --package kernel --target x86_64-unknown-none -- -D warnings
	cargo clippy --package kernel --target x86_64-unknown-none --features guest-tests -- -D warnings

clean: ## Remove build output
	rm -rf target build
