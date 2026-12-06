.PHONY: all build build-release install install-release clean test ci check fmt lint run demo release

LEVEL ?= minor

# Default target
all: check build test

# Build debug version
build:
	cargo build --workspace

# Build release version
build-release:
	cargo build --workspace --release

# Install debug binaries (ffkitty and fftv) to ~/.cargo/bin
install:
	cargo install --path ffkitty --locked --bins --debug --force
	cargo install --path fftv --locked --bins --debug --force

# Install release binaries (ffkitty and fftv) to ~/.cargo/bin
install-release:
	cargo install --path ffkitty --locked --bins --force
	cargo install --path fftv --locked --bins --force

# Clean build artifacts
clean:
	cargo clean

# Run tests (requires cargo-nextest)
test:
	cargo nextest run --workspace --no-tests=pass

# Mirror the CI workflow: fmt check, clippy, tests
ci: lint test

# Run clippy and check
check:
	cargo check --workspace
	cargo clippy --workspace --all-targets -- -D warnings

# Format code
fmt:
	cargo fmt --all

# Lint (check formatting)
lint:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets -- -D warnings

# Run with arguments (usage: make run ARGS="video.mp4")
run:
	cargo run -p ffkitty -- $(ARGS)

# Quick demo
demo: install
	@echo "=== ffkitty demo ==="
	ffkitty --help

# Bump version, regenerate CHANGELOG.md, tag, publish, and push (requires cargo-release + git-cliff)
release:
	cargo release $(LEVEL) --execute --no-confirm
