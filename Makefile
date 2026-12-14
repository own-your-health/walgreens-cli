BIN := walgreens
CARGO ?= cargo

.PHONY: build release test lint fmt fmt-check clean install deps smoke verify dev dogfood

# Every target that produces a binary signs it (cli-common's dev-sign.sh), so
# the code identity stays stable between builds. walgreens keeps one keychain item,
# the vault's key, and an ad-hoc signature would prompt for it on every
# rebuild.
build: SIGN_TARGET = target/debug/$(BIN)
build:
	$(CARGO) build
	@$(SIGN)

release: SIGN_TARGET = target/release/$(BIN)
release:
	$(CARGO) build --release
	@$(SIGN)

test:
	$(CARGO) test --features test-keys

lint:
	$(CARGO) clippy --locked --all-targets --features test-keys -- -D warnings
	$(CARGO) clippy --locked -- -D warnings

fmt:
	$(CARGO) fmt

fmt-check:
	$(CARGO) fmt --check

clean:
	$(CARGO) clean

deps:
	$(CARGO) fetch

# `--locked` builds from Cargo.lock, the versions the tests and audit ran on.
install: SIGN_TARGET = $${CARGO_INSTALL_ROOT:-$$HOME/.cargo}/bin/$(BIN)
install:
	$(CARGO) install --path . --locked --force
	@$(SIGN)

dev: SIGN_TARGET = target/debug/$(BIN)
dev:
	$(CARGO) build
	@$(SIGN)

# Offline smoke test: no network, no real record, and never the real
# keychain or vault: WALGREENS_KEYCHAIN_SERVICE makes the vault a test one
# under target/smoke-config with its key in a file there, and
# WALGREENS_TEST_ROOT points every service at a closed local port. HOME is
# there too: a config write takes its lock under it.
SMOKE_CONFIG := $(CURDIR)/target/smoke-config
HERMETIC := WALGREENS_KEYCHAIN_SERVICE=piekstra.walgreens.hermetic-tests XDG_CONFIG_HOME=$(SMOKE_CONFIG) \
	WALGREENS_TEST_ROOT=http://127.0.0.1:9/ HOME=$(CURDIR)/target/smoke-home
smoke: build
	@! grep -aq WALGREENS_TEST_KEYS target/debug/$(BIN)
	@./target/debug/$(BIN) --version >/dev/null
	@./target/debug/$(BIN) info >/dev/null
	@./target/debug/$(BIN) completions bash >/dev/null
	@rm -rf "$(SMOKE_CONFIG)"
	@$(HERMETIC) ./target/debug/$(BIN) -q profiles add smoke >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) -q auth status --profile smoke --json >/dev/null
	@$(HERMETIC) ./target/debug/$(BIN) -q auth status --json >/dev/null 2>&1; \
		test $$? -eq 2 || { echo "smoke: auth status without --profile is not exit 2"; exit 1; }
	@$(HERMETIC) ./target/debug/$(BIN) -q api POST /account/userInfo --profile smoke --json >/dev/null 2>&1; \
		test $$? -eq 3 || { echo "smoke: a read without a sign-in did not exit 3"; exit 1; }
	@for c in "auth login" "auth status" "auth logout" "auth reset" "profiles list" "profiles add" \
		"profiles rename" "profiles remove" "profiles leftovers" "patients list" "fills list" "immunizations list" "records export" api \
		"config path" "config show"; do \
		./target/debug/$(BIN) $$c --help >/dev/null || exit 1; done
	@echo "smoke ok"

verify: fmt-check lint test smoke

define SIGN
if [ -x "$$HOME/Dev/cli-common/scripts/dev-sign.sh" ]; then \
	"$$HOME/Dev/cli-common/scripts/dev-sign.sh" "$(SIGN_TARGET)"; \
else echo "cli-common/scripts/dev-sign.sh not found — $(SIGN_TARGET) left ad-hoc signed"; fi
endef

# The black-box tests against an installed walgreens (default: the one on
# PATH), on the synthetic walgreens.com: every command and error path of a release.
dogfood:
	@bin="$${WALGREENS_TEST_BIN:-$$(command -v walgreens)}"; \
	test -n "$$bin" || { echo "dogfood: no walgreens on PATH; install it or set WALGREENS_TEST_BIN to its path" >&2; exit 1; }; \
	echo "dogfood: testing $$bin"; \
	WALGREENS_TEST_BIN="$$bin" $(CARGO) test --test cli_surface --test account_e2e
