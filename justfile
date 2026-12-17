# The nightly used for rustdoc JSON, which is unstable.
# Bump deliberately, together with the rustdoc-types version and
# `JSON_TOOLCHAIN` in rustmax-rustdoc.
nightly := "nightly-2026-10-09"

default:
    just --list


install-cli:
    cargo install --path crates/rustmax-cli

clean: doc-clean
    cargo clean

check:
    cargo check -p rustmax
    cargo check -p rustmax --features rmx-profile-no-std
    cargo check -p rustmax --features rmx-profile-std
    cargo check -p rustmax --features rmx-profile-max
    cargo check -p rustmax-cli
    cargo check -p rustmax-macros-test
    cargo check -p rustmax --features=rmx-profile-portable --target=wasm32-unknown-unknown

test:
    cargo test -p rustmax --lib --tests --bins
    cargo test -p rustmax --features rmx-profile-std --lib --tests --bins
    cargo test -p rustmax --features rmx-profile-max --lib --tests --bins
    cargo test -p rustmax-macros-test
    cargo test -p rustmax-cli
    cargo test -p rustmax-codebrowser
    cargo check -p rustmax --features=rmx-profile-portable --target=wasm32-unknown-unknown
    cargo run -p rustmax-cli -- doctest

# Exercise tool install, update and uninstall against crates.io.
test-tools:
    cargo test -p rustmax-cli --test tools -- --ignored

# `--rustdoc` adds trait and impl navigation, which needs the pinned nightly.
# Build the cross-referenced source browser for this workspace.
browse *args:
    cargo run -p rustmax-cli -- browse {{args}}

test-rustdoc:
    cargo test -p rustmax --features rmx-profile-max --doc

test-musl:
    cargo check -p rustmax --target x86_64-unknown-linux-musl --features rmx-profile-portable

# The no-std profile must build on a target that has no std.
test-no-std:
    cargo check -p rustmax --target thumbv7em-none-eabihf --features rmx-profile-no-std

# The portable profile must build a wasm module that imports nothing.
test-wasm:
    cargo build -p rustmax-wasm-test --target wasm32-unknown-unknown
    node crates/rustmax-wasm-test/run.mjs target/wasm32-unknown-unknown/debug/rustmax_wasm_test.wasm
    cargo check -p rustmax --target wasm32-wasip1 --features rmx-profile-portable
    cargo check -p rustmax --target wasm32-unknown-unknown --features rmx-profile-web

test-min-version-build: maint-lock-minimum-versions
    cargo test -p rustmax --features rmx-profile-std

# The demoapp is its own workspace, so `just test` does not reach it.
test-demoapp:
    cd demoapp && cargo test

test-ci-linux: test test-musl test-no-std test-wasm test-demoapp

test-ci-win: test

lint:
    cargo deny check
    cargo audit
    cargo clippy
    #cargo fmt --check

# Build the site into docs/.
doc: doc-build

# Build the site into docs/ for deployment, with analytics.
doc-production: doc
    cargo run -p rustmax-cli --release -- add-analytics docs

maint-outdated:
    cargo outdated

maint-duplicates:
    cargo duplicates

maint-upgrade:
    cargo upgrade --incompatible --compatible=ignore

# useful prior to running `cargo audit`
maint-lock-minimum-versions:
    cargo +nightly update -Z minimal-versions

maint-audit:
    cargo audit
    cd demoapp && cargo audit



doc-clean:
    rm -rf docs

install-nightly:
    rustup toolchain install {{nightly}} --profile minimal --component rust-docs-json

doc-api: install-nightly
    rm -rf docs/api
    cargo run -p rustmax-cli --release -- rmxdoc -p rustmax --features rmx-profile-max --std -o docs/api

doc-book:
    rm -rf book/book
    cargo run --release -- rmxbook book book/book

doc-library:
    @if [ -n "${RUSTMAX_CI:-}" ]; then \
        cargo run --release -- refresh-library; \
    fi
    cargo run --release -- build-library --generate-library-page

# Report broken links within the rendered library. Upstream books have some
# of their own, so this reports rather than fails; pass --verbose for the list.
doc-check-library-links *args:
    cargo run -p rustmax-cli --release -- check-library-links {{args}}

export-search-index:
    cargo run -p rustmax-cli --release -- export-search-index

search query: export-search-index
    cargo run -p rustmax-cli -- search {{query}}

# Recompute the search parity corpus from www/search-core.js.
# Only after a deliberate algorithm change; see the script's comments.
gen-search-corpus:
    node crates/rustmax-cli/tests/gen-search-corpus.js

doc-www: doc-library export-search-index
    cargo run -p rustmax-cli --release -- build-www docs
    cp work/search-index.json docs/

# Requires a built site; run after doc-api.
doc-check-links:
    cargo run -p rustmax-cli --release -- validate-links

doc-build: doc-www doc-api doc-book doc-library
    mkdir -p docs/book
    cp -r book/book/* docs/book/
    mkdir -p docs/library
    cp -r work/library/* docs/library/
    just doc-check-links

publish_packages := "-p rustmax-macros -p rustmax -p rustmax-doctest -p rustmax-rustdoc -p rustmax-codebrowser -p rustmax-cli"

# Cargo publishes these in dependency order, and the dry run verifies
# each package against the others before any of them is on crates.io.
publish-dry:
    cargo publish {{publish_packages}} --dry-run

publish:
    cargo publish {{publish_packages}}

replace-version old new:
    sd "^version = \"{{old}}\"" "version = \"{{new}}\"" Cargo.toml
    fd --type file --exec sd "^rmx\.version = \"{{old}}\"" "rmx.version = \"{{new}}\""
    cargo check # update lockfile

anthology-build: anthology-index

anthology-list:
    cargo run -p rustmax-anthology -- --metadata-dir crates/rustmax-anthology/metadata \
        --fetched-dir crates/rustmax-anthology/fetched list

anthology-status:
    cargo run -p rustmax-anthology -- --metadata-dir crates/rustmax-anthology/metadata \
        --fetched-dir crates/rustmax-anthology/fetched status

anthology-process id:
    cargo run -p rustmax-anthology -- --metadata-dir crates/rustmax-anthology/metadata \
        --fetched-dir crates/rustmax-anthology/fetched process {{id}}
    just anthology-index

anthology-process-all:
    cargo run -p rustmax-anthology -- --metadata-dir crates/rustmax-anthology/metadata \
        --fetched-dir crates/rustmax-anthology/fetched process all
    just anthology-index

anthology-build-book: anthology-index
    cargo run -p rustmax-anthology -- --metadata-dir crates/rustmax-anthology/metadata \
        --fetched-dir crates/rustmax-anthology/fetched \
        --book-dir crates/rustmax-anthology/book build

anthology-index:
    cargo run -p rustmax-anthology -- --metadata-dir crates/rustmax-anthology/metadata \
        --fetched-dir crates/rustmax-anthology/fetched generate-index
