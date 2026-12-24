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
