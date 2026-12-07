#!/bin/bash

set -euxo pipefail

cd "$(dirname "$0")/.."

TOOLCHAIN=1.97.1
rustup default $TOOLCHAIN

# The pinned nightly for API docs is installed by the justfile's doc-api recipe.
cargo install just --locked
# Netlify sets CONTEXT to "production" only for the main site deploy,
# not for deploy previews or branch deploys.
if [ "${CONTEXT:-}" = production ]; then
    RUSTMAX_CI=1 just doc-production
else
    RUSTMAX_CI=1 just doc
fi
