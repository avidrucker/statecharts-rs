# The one list of every test, build and run command in this repo (issue 43). CI calls only these targets,
# apart from installing tools. `make help` lists them.
#
# Variables, with their defaults:
#   PY=_py CLJ=_clj      checkouts of statecharts-py and of the Clojure library (tools/oracle/README.md)
#   COUNT=1000 SEED=1    random cross-check size and seed
#   BOUNDS="3 2 2 3"     exhaustive bounds: states events transitions length
#   FEATURES=            exhaustive features, e.g. "--history --send" (tools/oracle/EQUIVALENCE.md)
#   SHARD=               one shard, I/N counting from 0, e.g. 0/8 (empty: the whole class, or every mutant)
#   CLJ_REPO=avidrucker/statecharts   the Clojure repository named in exhaustive-summary
#   MUTANTS_ARGS=        more arguments for tools/mutants.sh, e.g. "-f src/ecma.rs" for one file

PY ?= _py
CLJ ?= _clj
COUNT ?= 1000
SEED ?= 1
BOUNDS ?= 3 2 2 3
FEATURES ?=
SHARD ?=
CLJ_REPO ?= avidrucker/statecharts
MUTANTS_ARGS ?=
WORK ?=

.PHONY: help ci fmt-check test-headers lint clippy test check-features doc msrv \
	oracle-deps oracle-regressions crosscheck crosscheck-order-sensitive exhaustive exhaustive-count \
	exhaustive-summary mutants mutants-report

help: ## List every target
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | sed 's/:.*## /\t/' | expand -t 28

ci: lint test check-features doc ## Everything the CI test job runs, in its order

fmt-check: ## cargo fmt --check
	cargo fmt --check

test-headers: ## Check every test's header (TESTING.md)
	python3 tools/check_test_headers.py tests src

clippy: ## Clippy, all targets, in the three feature sets CI uses
	cargo clippy --all-targets --locked
	cargo clippy --all-targets --locked --no-default-features
	cargo clippy --all-targets --locked --all-features

lint: fmt-check test-headers clippy ## fmt-check, test-headers and clippy

test: ## cargo test in the three feature sets CI uses (all features needs DATABASE_URL for Postgres)
	cargo test --locked
	cargo test --locked --no-default-features
	cargo test --locked --all-features

check-features: ## cargo check each storage backend on its own
	cargo check --locked --no-default-features --features sqlite
	cargo check --locked --no-default-features --features postgres

doc: ## Docs, with warnings as errors
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked --all-features

msrv: ## cargo check on the rust-version in Cargo.toml (that toolchain must be installed)
	cargo "+$$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)" check --locked --all-features

oracle-deps: ## Install nbb for the oracle (tools/oracle)
	cd tools/oracle && pnpm install --frozen-lockfile

oracle-regressions: ## Replay the recorded regression cases against Tony's engines (CLJ)
	tools/oracle/crosscheck.sh - $(CLJ) --cases "$(CURDIR)/tools/oracle/regressions/cases.json"

crosscheck: ## Random cross-check: COUNT charts from SEED (PY, CLJ)
	tools/oracle/crosscheck.sh $(PY) $(CLJ) $(COUNT) $(SEED)

crosscheck-order-sensitive: ## The same, with order-sensitive charts
	tools/oracle/crosscheck.sh $(PY) $(CLJ) $(COUNT) $(SEED) --order-sensitive

exhaustive: ## Exhaustive cross-check of one SHARD of BOUNDS with FEATURES (PY, CLJ)
	tools/oracle/crosscheck.sh $(PY) $(CLJ) --exhaustive $(BOUNDS) $(SHARD) $(FEATURES)

exhaustive-count: ## How many charts and cases BOUNDS with FEATURES has
	@python3 tools/enumerate_differential.py $(PY) $(BOUNDS) $(FEATURES) --count

exhaustive-summary: ## The sentence an exhaustive run reports when every shard passed
	@set -- $(BOUNDS); features="$(strip $(FEATURES))"; \
	size=$$(python3 tools/enumerate_differential.py $(PY) $(BOUNDS) $(FEATURES) --count); \
	py=$$(git -C $(PY) rev-parse --short HEAD); clj=$$(git -C $(CLJ) rev-parse --short HEAD); \
	this=$$(git rev-parse --short=7 HEAD); \
	msg="All 8 shards passed. For every chart with at most $$1 states, $$2 events and $$3 transitions, features: $${features:-none} (the class in tools/enumerate_differential.py), and every sequence of $$4 events: statecharts-py $$py, this crate $$this and $(CLJ_REPO) $$clj (sync and async) agree on every step. $$size."; \
	echo "$$msg"; if [ -n "$$GITHUB_STEP_SUMMARY" ]; then echo "$$msg" >> "$$GITHUB_STEP_SUMMARY"; fi

mutants: ## Plant bugs in one SHARD with cargo-mutants (exit 3: survivors not in tools/mutants-baseline.txt)
	tools/mutants.sh $(if $(SHARD),--shard $(SHARD)) $(MUTANTS_ARGS)

mutants-report: ## The same, but survivors not in the baseline still pass (exit 3), as the mutation workflow reports them
	tools/mutants.sh $(if $(SHARD),--shard $(SHARD)) $(MUTANTS_ARGS) || [ $$? = 3 ]
