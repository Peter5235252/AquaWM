#!/usr/bin/env bash
# Fails if any first-party crate contains the `unsafe` keyword.
# The approved low-level safe-API shim crate (crates/aquawm-egl) is the only
# permitted exception and is audited separately.
set -euo pipefail
cd "$(dirname "$0")/.."

if grep -rnw --include='*.rs' 'unsafe' crates/ --exclude-dir=aquawm-egl; then
    echo "error: 'unsafe' token found in a first-party crate" >&2
    exit 1
fi

echo "check-no-unsafe: clean"
