# AccessKit macOS adapter

This is the macOS adapter for [AccessKit](https://accesskit.dev/). It exposes an AccessKit accessibility tree through the Cocoa `NSAccessibility` protocol.

SparkLine backport
-------------------

Based on crates.io accesskit_macos 0.18.1 (SHA256 7329821f3bd1101e03a7d2e03bd339e3ac0dc64c70b4c9f9ae1949e3ba8dece1).
src/subclass.rs and KVO tests from AccessKit/accesskit@451885c1850ec1800cea1d0660bf8ba62e0f410d
(PR 835), adapted to a standalone main-thread test runner without extra dependencies.
On macOS run cargo test --manifest-path vendor/accesskit_macos/Cargo.toml --test kvo.
Remove this override when updating to a compatible adapter containing the fix.
