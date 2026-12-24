SHELL := /bin/bash
.DEFAULT_GOAL := help

LOADER := target/x86_64-unknown-uefi/release/boot.efi
KERNEL := target/x86_64-unknown-none/release/kernel
IMAGE  := build/marrow.img

.PHONY: help build iso run test check clean

help: ## List targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/'

build: ## Compile the loader and the kernel in release mode
	cargo build --release --package boot --target x86_64-unknown-uefi
	cargo build --release --package kernel --target x86_64-unknown-none

iso: build ## Write the bootable disk image build/marrow.img
	cargo xtask image --loader "$(LOADER)" --kernel "$(KERNEL)" --out "$(IMAGE)"

run: iso ## Boot the image in a QEMU window with serial on stdio
	cargo xtask run --image "$(IMAGE)"

test: ## Run the host unit tests, then boot the image in headless QEMU
	cargo test --workspace
	@$(MAKE) iso
	cargo xtask test --image "$(IMAGE)"

check: ## Check formatting and lints for host and target packages
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo clippy --package boot --target x86_64-unknown-uefi -- -D warnings
	cargo clippy --package kernel --target x86_64-unknown-none -- -D warnings

clean: ## Remove build output
	rm -rf target build
