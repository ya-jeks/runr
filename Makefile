test: cucumber
	cargo clippy --fix --allow-dirty -- --deny "warnings" && cargo test --lib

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
