# `test` must not rewrite sources: clippy runs without `--fix`.
test: cucumber
	cargo clippy --all-targets --locked -- --deny warnings && cargo test --locked --lib --test unit

test-coverage:
	cargo install cargo-tarpaulin
	cargo tarpaulin --out Html --output-dir coverage

build:
	cargo build --release

# Usage: make cucumber FEATURE=bootstrap.feature
# Usage: TAGS=@slow make cucumber
# Usage: TAGS=@smoke,@critical make cucumber
FEATURE_ARGS = $(if $(FEATURE),-i tests/bdd/features/$(FEATURE),)
# Example:
#EXTRA_ARGS=--nocapture debug

cucumber:
	BDD_FILTER="$(BDD_FILTER)" TAGS="$(TAGS)" cargo test --test bdd -- $(FEATURE_ARGS) $(EXTRA_ARGS)
