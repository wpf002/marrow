#!/usr/bin/env bash
# Installs the host tools and creates any missing part of the MarrowOS tree.
# Existing files are never overwritten, so it is safe to run on a clone.
set -euo pipefail

cd "$(dirname "$0")/.."

readonly RUST_VERSION="1.95.0"
readonly BREW_PACKAGES=(qemu mtools gptfdisk)
# The first release with "-run-with exit-with-parent", which make test uses.
readonly OLDEST_QEMU="10.2"
readonly DIRECTORIES=(
  boot/src           # UEFI loader
  kernel/src         # kernel
  crates             # no_std libraries shared by loader, kernel, userland and host tools
  user               # init, shell, utilities, runtime
  tools              # host-side image builder and QEMU test runner
  docs
  scripts
)

fail() {
  echo "bootstrap: $*" >&2
  exit 1
}

# Writes stdin to $1 unless the file already exists.
create_file() {
  local path="$1"
  if [[ -e "$path" ]]; then
    cat >/dev/null
    echo "keep    $path"
    return
  fi
  mkdir -p "$(dirname "$path")"
  cat >"$path"
  echo "create  $path"
}

# Succeeds if version $1 is $2 or newer. Both are numbers separated by dots.
is_at_least() {
  local -a actual oldest
  local index
  IFS=. read -r -a actual <<<"$1"
  IFS=. read -r -a oldest <<<"$2"
  for index in "${!oldest[@]}"; do
    ((${actual[index]:-0} > oldest[index])) && return 0
    ((${actual[index]:-0} < oldest[index])) && return 1
  done
  return 0
}

# Prints the version of the QEMU that make test would start.
qemu_version() {
  local output
  output="$(qemu-system-x86_64 --version)" || fail "qemu-system-x86_64 does not run"
  [[ "$output" =~ version\ ([0-9]+(\.[0-9]+)+) ]] || fail "unexpected QEMU version: $output"
  echo "${BASH_REMATCH[1]}"
}

ensure_qemu_version() {
  local version
  version="$(qemu_version)"
  if ! is_at_least "$version" "$OLDEST_QEMU"; then
    echo "upgrade qemu $version"
    brew upgrade qemu
    version="$(qemu_version)"
    is_at_least "$version" "$OLDEST_QEMU" ||
      fail "QEMU $OLDEST_QEMU or newer is needed, but $(command -v qemu-system-x86_64) is $version"
  fi
}

install_host_tools() {
  [[ "$(uname -s)" == "Darwin" ]] || fail "this script supports macOS hosts only"
  command -v brew >/dev/null || fail "Homebrew is required: https://brew.sh"
  command -v rustup >/dev/null || fail "rustup is required: https://rustup.rs"

  local package
  for package in "${BREW_PACKAGES[@]}"; do
    brew list --versions "$package" >/dev/null || brew install "$package"
  done
  ensure_qemu_version
  rustup toolchain install "$RUST_VERSION" --profile minimal --no-self-update \
    --component rustfmt,clippy \
    --target x86_64-unknown-none,x86_64-unknown-uefi
}

create_tree() {
  mkdir -p "${DIRECTORIES[@]}"

  create_file rust-toolchain.toml <<EOF
[toolchain]
channel = "$RUST_VERSION"
profile = "minimal"
components = ["rustfmt", "clippy"]
targets = ["x86_64-unknown-none", "x86_64-unknown-uefi"]
EOF

  create_file Cargo.toml <<'EOF'
[workspace]
resolver = "3"
members = []

[workspace.package]
version = "0.1.0"
edition = "2024"
publish = false

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"

[workspace.lints.clippy]
undocumented_unsafe_blocks = "deny"

[profile.dev]
panic = "abort"

[profile.release]
panic = "abort"
debug = "line-tables-only"
EOF

  create_file .cargo/config.toml <<'EOF'
[target.x86_64-unknown-none]
rustflags = [
  "-C", "relocation-model=static",
  "-C", "force-frame-pointers=yes",
]
EOF

  create_file .gitignore <<'EOF'
/target/
/build/
.DS_Store
.env*
!.env.example
EOF

  create_file Makefile <<'EOF'
SHELL := /bin/bash
.DEFAULT_GOAL := help

QEMU     := qemu-system-x86_64
FIRMWARE := $(shell brew --prefix qemu)/share/qemu/edk2-x86_64-code.fd
ESP      := build/esp

QEMU_FLAGS := -machine q35 -cpu max -m 512M \
	-drive if=pflash,format=raw,readonly=on,file=$(FIRMWARE) \
	-drive format=raw,file=fat:rw:$(ESP) \
	-serial stdio -no-reboot

.PHONY: help run clean

help: ## List targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/'

run: ## Boot build/esp in QEMU
	@mkdir -p $(ESP)
	$(QEMU) $(QEMU_FLAGS)

clean: ## Remove build output
	rm -rf target build
EOF
}

install_host_tools
create_tree
echo "bootstrap: done"
