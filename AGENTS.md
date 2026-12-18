# Contributor instructions for the central service

This repository is at the documentation stage. Build commands below are future checks. Read the current [milestone](https://github.com/sjm42/hopaganda-proto/blob/master/development/milestones.md) before implementation. Follow the [shared workflow](https://github.com/sjm42/hopaganda-proto/blob/master/development/collaboration.md) and [review checklist](https://github.com/sjm42/hopaganda-proto/blob/master/development/review.md). Offline, find the shared guides under the sibling `hopaganda-proto/development/` directory.

## Firmware requirements

- Write the entire Hopaganda firmware application in Rust, including startup, board drivers and hardware adapters.
  Do not write, generate or add C or C++ source, headers, shims or custom native ESP-IDF components.
- Define a Rust `fn main()` for each firmware binary and build it with Cargo. For ESP-IDF builds, use `esp-idf-sys` with
  `binstart` and use `embuild` in `build.rs` to propagate the SDK configuration and linker arguments. Use the standard
  SDK and bootloader through this build flow.
- Prefer the high-level `esp-idf-svc` and HAL APIs. Use Rust SDK bindings when those APIs lack an operation. Keep
  ESP-IDF dependencies in the firmware crates.

## Ownership and checks

Read [service design](docs/service.md), [deployment plan](docs/deployment.md), [MQTT contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md) and [security policy](https://github.com/sjm42/hopaganda-proto/blob/master/docs/security.md). Own the managed API, persistent state, assignment, enrollment, history and optional broker integration. No broker-specific requirement for relay firmware.

Use stable Rust for Linux. Once implemented run `cargo test` and add focused tests for scoped PATCH requests, no-op updates, offline acceptance, retained rebuild, approval, ACL denial and recovery after rollback. Use a disposable broker only for explicit integration tests. No live credentials, cloud dependency or production deployment in routine checks.

A broker acknowledgement is not panel application. Preserve pending publications across restart. Preview with the shared renderer and matching assets. Keep authoring data separate from credentials used to operate infrastructure.

## Working agreements

- One writer per repository. Inspect status and preserve unrelated edits. Use adjacent checkouts for local path dependencies. Bring cross-component changes to the protocol owner with a reproducer and compatibility impact.
- English, Rust 2024, snake_case modules, CamelCase types, 120-column formatting and consistent imports. Use `cargo fmt --check` and Clippy when a manifest exists. Avoid panic, expect and unwrap in operational paths. Favor focused local tests and justified dependencies. No CI or container requirement.
- Retain the MIT license for project work and preserve third-party notices. Use SPDX identifiers where appropriate. Keep private branding, infrastructure secrets, real backups and installation data out of Git. Public fixtures are fictional.
- Verify changes and inspect the staged diff before any local commit. No remote pushes, tags or history rewrites without explicit direction. Report the exact checks, commits, dependency revisions and remaining hardware gaps. Update relevant documentation when behaviour changes.
