#!/bin/sh
# Tests the parts of the Swift app that need no interface and no sound.
set -e
cd "$(dirname "$0")/.."
mkdir -p target
swiftc -swift-version 5 -parse-as-library app/Links.swift app/PausePlan.swift app/tests/*.swift -o target/app-tests
target/app-tests
