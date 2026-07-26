.PHONY: all build test lint clean

all: lint test

build:
	cargo build --release

test:
	cargo test

lint:
	cargo fmt --check
	cargo clippy --all-targets --all-features -- -D warnings

clean:
	cargo clean
