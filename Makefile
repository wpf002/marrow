SHELL := /bin/bash
.DEFAULT_GOAL := help

LOADER := target/x86_64-unknown-uefi/release/boot.efi
# The user programs lie beside the kernel, whose build embeds them.
PROGRAMS := target/x86_64-unknown-none/release
KERNEL := $(PROGRAMS)/kernel
IMAGE  := build/marrow.img
PROGRAM_PACKAGES := --package user --package init --package account-programs --package shell \
	--package utilities --package desktop
# What goes into /bin of both images: every program that the manifests of these packages name.
BIN_PROGRAMS := init $(shell sed -n '/^\[\[bin\]\]/{n;s/^name = "\(.*\)"/\1/p;}' \
	programs/accounts/Cargo.toml programs/shell/Cargo.toml programs/utilities/Cargo.toml \
	programs/desktop/Cargo.toml)
BIN_ARGUMENTS := $(foreach program,$(BIN_PROGRAMS),--program "$(PROGRAMS)/$(program)")
# What `make run` boots. It keeps what the system writes.
RUN_DISK := build/run.img
# TCP ports of the host that lead to the system in `make run`, such as FORWARD="8080:80".
FORWARD ?=

# The kernel with the guest tests has its own target directory, so neither build replaces the other.
GUEST_TEST_TARGET := target/guest-tests
GUEST_TEST_PROGRAMS := $(GUEST_TEST_TARGET)/x86_64-unknown-none/release
GUEST_TEST_KERNEL := $(GUEST_TEST_PROGRAMS)/kernel
GUEST_TEST_IMAGE  := build/marrow-guest-tests.img
# How a kernel with the guest tests finds out which one to run. The released kernel must not have it.
GUEST_TEST_MARKER := opt/org.marrowos/test

.PHONY: help build programs guest-test-programs iso guest-test-iso check-released-kernel run reset-disk test check clean

help: ## List targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/'

build: programs ## Compile the loader, the user programs and the kernel in release mode
	cargo build --release --package boot --target x86_64-unknown-uefi
	MARROW_PROGRAMS="$(CURDIR)/$(PROGRAMS)" \
		cargo build --release --package kernel --target x86_64-unknown-none

programs:
	cargo build --release $(PROGRAM_PACKAGES) --target x86_64-unknown-none

guest-test-programs:
	cargo build --release $(PROGRAM_PACKAGES) --target x86_64-unknown-none \
		--features test-programs --target-dir "$(GUEST_TEST_TARGET)"

iso: build ## Write the bootable disk image build/marrow.img
	cargo xtask image --loader "$(LOADER)" --kernel "$(KERNEL)" $(BIN_ARGUMENTS) --out "$(IMAGE)"

guest-test-iso: build guest-test-programs ## Write the disk image that contains the guest tests
	MARROW_PROGRAMS="$(CURDIR)/$(GUEST_TEST_PROGRAMS)" \
		cargo build --release --package kernel --target x86_64-unknown-none \
		--features guest-tests --target-dir "$(GUEST_TEST_TARGET)"
	cargo xtask image --loader "$(LOADER)" --kernel "$(GUEST_TEST_KERNEL)" $(BIN_ARGUMENTS) \
		--program "$(PROGRAMS)/hello" --program "$(GUEST_TEST_PROGRAMS)/hostile-window" \
		--out "$(GUEST_TEST_IMAGE)"

# Finding the marker in the other kernel shows that the search works.
check-released-kernel: iso guest-test-iso
	grep -qF "$(GUEST_TEST_MARKER)" "$(GUEST_TEST_KERNEL)"
	! grep -qF "$(GUEST_TEST_MARKER)" "$(KERNEL)"
	cargo xtask check-programs --released-kernel "$(KERNEL)" \
		--guest-test-kernel "$(GUEST_TEST_KERNEL)" --programs "$(GUEST_TEST_PROGRAMS)"

run: iso ## Boot the system in a QEMU window with serial on stdio, with a disk that keeps its files outside /bin
	cargo xtask run --image "$(IMAGE)" --disk "$(RUN_DISK)" $(foreach ports,$(FORWARD),--forward $(ports))

reset-disk: ## Delete the disk of `make run`, so the next one starts afresh
	rm -f "$(RUN_DISK)"

test: ## Run the host unit tests, then boot both images in headless QEMU
	cargo test --workspace
	@$(MAKE) check-released-kernel
	cargo xtask test --image "$(IMAGE)" --guest-test-image "$(GUEST_TEST_IMAGE)"

check: programs guest-test-programs ## Check formatting and lints for host and target packages
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo clippy --package boot --target x86_64-unknown-uefi -- -D warnings
	cargo clippy $(PROGRAM_PACKAGES) --target x86_64-unknown-none -- -D warnings
	cargo clippy $(PROGRAM_PACKAGES) --target x86_64-unknown-none --features test-programs -- -D warnings
	MARROW_PROGRAMS="$(CURDIR)/$(PROGRAMS)" \
		cargo clippy --package kernel --target x86_64-unknown-none -- -D warnings
	MARROW_PROGRAMS="$(CURDIR)/$(GUEST_TEST_PROGRAMS)" \
		cargo clippy --package kernel --target x86_64-unknown-none --features guest-tests -- -D warnings

clean: ## Remove build output
	rm -rf target build
