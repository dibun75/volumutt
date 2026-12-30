#!/bin/sh
# Tests the parts of the Swift app that need no interface and no sound.
set -e
cd "$(dirname "$0")/.."
mkdir -p target
swiftc -swift-version 5 -parse-as-library app/Links.swift app/tests/link-tests.swift -o target/link-tests
target/link-tests
