# List the recipes.
default:
    @just --list

# Enter the development shell.
dev:
    nix develop

# Run the tests.
test:
    cargo test

# Format the sources.
fmt:
    cargo fmt

# Everything CI would gate on: formatting, lints, tests, the package build.
check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test
    nix build
