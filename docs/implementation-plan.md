# Politburo implementation plan

**Agreed scope.** Politburo is the sole policy authority for managed relays and displays. One default and one
display policy per relay cover the first installation. Relays enroll over device HTTPS on a configured nonstandard
port, use a shared MQTT broker over TLS, and upload backups automatically over HTTPS. Both listeners can be
Internet-reachable. Standalone installations retain local authoring and settings. Managed devices keep cached policy
during outages. The green button still checks in immediately over BLE. Relay restore stays local. A one-day-old
Politburo snapshot is an acceptable recovery point. The VM holds all live authority, including revocations.
The [decision record](decisions.md) settles the design questions and takes precedence over older wording.

## Starting point

| Repository | Baseline for implementation |
|---|---|
| hopaganda | Public introduction and operator guides. |
| hopaganda-proto | Bounded v1 Content and Report codecs, managed revision comparison, JSON, BLE link and display settings record. Phase 0 contracts reviewed: `managed` module (feature `json`), device HTTPS interface, managed MQTT payloads, BLE managed flag (reserved), relay managed-mode states. |
| hopaganda-render | Shared typed-document renderer, E1002 profile, optional PNG and build-time branding. |
| hopaganda-relay | Standalone relay 1.2.2 with a Linux portable core and a completed on-board TLS trial. Managed mode starts in phase 2. |
| hopaganda-display | Display 1.1.2: bonded BLE check-in, relay settings with local fields, maintenance on request, resumable BLE firmware. |
| hopaganda-politburo | Phases 1A and 1B implemented. Linux TLS delivery, restart recovery, and managed broker callbacks have passed. |

Standalone hardware checks that managed mode builds on have passed: settings handover, maintenance on request,
replacement restore with identity takeover, and factory reset. Open: the display's 3.5 V low-battery rule and
token-check timing. The pilot is smaller than the fleet anticipated after a company-wide adoption: 4–7 sites with
2–6 displays per site, usually 2–3. Use 20 relays and 100 displays as a host simulation target for server and
broker load. [Milestones](https://github.com/sjm42/hopaganda-proto/blob/master/development/milestones.md)

## Lanes and ownership

Work runs in parallel lanes. Each repository has one writer at a time. A lane reads its siblings through local path
dependencies and never edits them. A need in another repository goes to that lane's owner as a written request with
a reproducer.

| Lane | Repository | Starts | Depends on |
|---|---|---|---|
| A · Contracts | hopaganda-proto | Now | Decisions only |
| B · Central service | hopaganda-politburo | Phases 1A and 1B done | Existing v1 Content and Report and lane A contracts |
| C · Relay firmware | hopaganda-relay | TLS trial done. Phase 2 next | Lane A before managed mode |
| D · Display firmware | hopaganda-display | Phase 2 | Lane A's BLE managed flag |

During phase 0, lane A adds to `hopaganda-proto` without changing existing public APIs, so lanes B and C keep
building. Lane C keeps the portable relay core's public surface stable while lane B's simulator uses it; a planned
change is announced with the new signatures first.

## Phase 0 · Contracts (lane A) — reviewed

Reviewed by the user on 2026-12-20; the outcomes are in the [decision record](decisions.md#contract-review-gate-0).
Encodings: JSON for device HTTPS bodies and the managed MQTT settings, display list and status payloads; the
existing v1 Postcard records for content (`relay/R/set`) and acceptance (`relay/R/reported`). Types, validation and
fictional vectors live in `hopaganda_proto::managed` and `tests/managed.rs`; every JSON example in the documents is
a tested vector.

1. **Device HTTPS interface** ([device-api.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/device-api.md)):
   enrollment request, poll, collect and confirm; pending display pairings; backup upload; firmware downloads; the
   revision check. Session secret and device token as bearer secrets, error codes, retries and limits.
2. **Managed MQTT payloads** ([mqtt.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot)):
   `RelayConfig`, `RelayDisplays`, `ConfigReported`, `RelayStatus`, `DisplayStatus`, the broker access matrix,
   acceptance rules (`state::stream`) and revisions (`state::next_revision`).
3. **BLE managed flag** ([link.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/link.md#display-settings)):
   feature 128 and `Welcome` flag 4, reserved as `Features::MANAGED` and `WELCOME_MANAGED`. The codec keeps
   refusing the flag until lanes C and D adopt it together in phase 2, with vectors.
4. **Relay managed-mode states** ([enrollment.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md#managed-mode-states-draft)):
   stored state, transitions, locks while managed, restore and factory reset.

**Gate 0:** passed once the contracts are committed in `hopaganda-proto`. Lane B starts phase 1B; lanes C and D
start phase 2. A contract change after gate 0 goes through lane A with updated vectors.

## Phase 1 · Server core and relay TLS (parallel)

### 1A · Write path on Linux (lane B, done)

- One Rust 2024 binary for Debian. Tokio, Axum and server-rendered Askama templates compiled into the binary.
  `thiserror` for typed failures, `anyhow` at process boundaries, `tracing` for structured logs and
  `serde`/`serde_json` for JSON. A maintained MQTT 3.1.1 client.
- Embedded Turso Database 0.8.4 from the first migration: `turso` with `pure-rust-crypto` and default features
  disabled, locked. Keep it behind a thin storage layer. One task owns writes and snapshots. WAL mode,
  `synchronous=FULL`, explicit foreign keys. No cloud sync or experimental storage modes. Daily `VACUUM INTO`
  snapshots, published only when complete and restore-tested. Qualify migrations, restore and interrupted writes
  with the real schema. [Turso 0.8.4 compatibility](https://github.com/tursodatabase/turso/blob/v0.8.4/COMPAT.md)
- Two HTTPS listeners, operator and device, each TLS 1.3 only with HTTP/1.1, rustls with the AWS-LC provider,
  no HTTP/2 or early data. In 1A the device listener serves only a health route. RustCrypto Argon2id for the
  despot password and SHA-256 for digests. Bootstrap and reset the despot password through the CLI; a reset
  invalidates sessions. Cookie sessions with CSRF protection.
- Content API from the [service design](service.md#proposed-integration-contract): typed content validated with
  `hopaganda-proto`, strong ETags with `If-Match`, identical submissions preserved, per-relay default assignment.
  Preview with `hopaganda-render` (`proto,png`).
- Durable outbox: exact payload bytes and issued time per revision, coalescing, per-topic order, acknowledged
  generation compared before clearing. Rebuild retained state from the database after a broker restart.
  Revisions are `max(now in ms, last + 1)`.
- Publish v1 Content on retained `relay/R/set` and ingest `relay/R/reported`. Static per-relay broker accounts are
  enough for 1A.
- Relay simulator built on the relay crate's portable core (`Relay<S>`, an in-memory `Store`, `Relay::mqtt`), so it
  cannot drift from firmware. Keep the adapter in one module. Run two relays in tests and the 20-relay, 100-display
  load target as an explicit ignored test.
- Integration tests against a disposable local broker are explicit and ignored by default.

### 1B · Device interface and managed topics (lane B, done)

Use `managed::decode` and `managed::encode` for JSON device bodies and MQTT records. Use the shared
`managed::Availability` codec for bare ASCII presence and the v1 Postcard codec for content and its acceptance.
Stream archive and firmware bytes in their original formats. Ask lane A for shared contract changes.
[Managed wire formats](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot)

- **Device listener routes** per `device-api.md`, all under `/device/v1`, each bounded before reading the body:
  - Enrollment: request (window-gated, one pending request per relay ID, a new session secret replaces it), poll,
    collect (repeatable until confirm) and confirm. Store SHA-256 digests of the session secret and device token,
    and a hash of the MQTT password. Unconfirmed credentials expire after 15 minutes and are then denied.
  - Pending display pairings: keyed by display ID, idempotent; approval and rejection by the despot.
  - Backup upload: `Content-Digest`, 256 KiB limit, `state.device` must equal the relay; 201 new, 200 identical;
    acknowledge after a durable write. Retention and download stay in phase 4.
  - Firmware downloads: content-addressed by SHA-256, only files named in that relay's current or previous config,
    `Range` support.
  - Revision check: `current` or `fenced`; a fenced relay gets no further publications until the despot resolves it.
  - Error bodies with the contract's codes; rate limiting with `Retry-After`.
- **Operator GUI:** open the 15-minute enrollment window; a pending row with relay ID, code, model, firmware and
  import preview; approve with optional import of names, Wi-Fi profiles, token hashes, time zone, hostname, NTP
  server and OLED timeout; reject. Approve or reject pending displays and name them.
- **Firmware store:** upload a display package (validate its `HGFW` header with `hopaganda_proto::firmware`) or a
  relay image (validate the ESP-IDF app descriptor: project `hopaganda-relay`, chip, version), at most 5 MiB less 4 KiB and
  5 MiB. Keep each file once by SHA-256 on disk beside the database and its metadata in Turso. Assign per relay.
- **Publish** `relay/R/config` and `relay/R/displays` through the existing outbox, each its own revision stream, from
  the central settings, display defaults, firmware assignment and approved list. Validate the record each display
  would receive (`RelayConfig::display_record`) before publishing. Warn when a relay's Wi-Fi gives its displays no
  WPA-Personal profile.
- **Ingest** `relay/R/config/reported`, `relay/R/status`, `relay/R/availability` and `relay/R/display/D/status`;
  keep observation times and treat retained copies as prior evidence.
- **Broker auth:** RMQTT HTTP auth and ACL callbacks on loopback (`/mqtt/auth`, `/mqtt/acl`) check client ID,
  credentials and the topic matrix from `mqtt.md` against the database. Static accounts remain for tests only.
- **Relay revoke:** despot confirmation with relay ID and reason, VM-local append-only journal outside Turso,
  device token and MQTT credentials denied, live session kicked through RMQTT's loopback API, kick retryable and its
  state shown.
- **Simulator:** until the relay core gains managed mode in phase 2, drive the device API and managed topics with a
  test client built on the `managed` types: enroll, collect, confirm, receive config and displays, report, submit
  pairings, upload a backup, fetch firmware, get fenced. Include a revoke and a database restore with journal replay.

### 1C · Relay TLS trial (lane C, done)

On the Wio-LR2021, ESP-MQTT and device HTTPS negotiated TLS 1.3. The relay verified the leaf pin, hostname
and validity dates. Sixty pinned HTTPS requests during a BLE firmware transfer succeeded without a controller
assert. Pinned relay OTA and MQTT recovery after broker outages also passed on the board. The trial records
the PSRAM placement and the measured internal heap and stack headroom.
[Relay TLS trial results at acf408a](https://github.com/sjm42/hopaganda-relay/blob/acf408a457d7c50a027964b248d506689a86f56d71b36f9329d338c2b8d9f2a7/notes/firmware-design.md#tls-trial-results-2026-12-20)

### Gate 1 · Passed on 2026-12-20

On Linux with local RMQTT 0.24.0, Politburo published retained QoS 1 content over TLS to two portable relay
simulators. It coalesced edits made while RMQTT was down. A Politburo child process reopened the database
and delivered the newest content after the broker restarted. After terminating that process and restarting
the broker again, a fresh Politburo process rebuilt the retained bytes from the same database. Relay A
recognized the replay. The real callback test also passed managed enrollment, ACL denial and revocation.
Lane C supplied the separate board evidence for both TLS connections and the OTA path.

```bash
cargo test --locked rmqtt_tls_delivery_and_restart -- --ignored --nocapture
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo test --locked --offline -- --ignored
```

The targeted restart test passed. Formatting and Clippy passed. The normal suite passed 18 tests with
3 ignored. The explicit ignored run passed all 3 tests, including the 20-relay, 100-display fleet simulation.
The firmware test checked HTTP/1.1 framing on 200 and 206 and rejected out-of-scope digests.

## Phase 2 · Managed mode on hardware (lanes B, C, D)

- **Relay (C):** managed state machine and persistence, enrollment client with certificate pin, credential storage,
  intake of `config` and `displays`, pending display pairings over HTTPS, status republish on every connect, locks
  on local authoring and policy writes, staged Wi-Fi changes with revert, mapping from central content revision to
  BLE offer revision and fingerprint, automatic backup upload. When switching to managed mode, change the
  MQTT client ID from the standalone form to the bare relay ID specified by the contract.
  For firmware downloads, the relay pins the leaf certificate SHA-256 in an mbedTLS verification callback.
  HTTPS OTA with a pin already works on the board. Fetch and verify the display package and offer it over BLE.
  Stream the relay image into the inactive slot, restart at a quiet moment and report rollback. Diagnostics,
  emergency connectivity repair, OTA by URL in the recovery AP and local archive restore stay available.
- **Display (D):** feature 128 and the managed flag: drop and lock local values, lock the settings page, report an
  empty local-field mask. Lanes A, C and D enable flag 4 in the codec together, with vectors. Ship it to every
  display over BLE before its relay becomes managed.
- **Politburo (B):** whatever the bench pass shows missing from 1B, and the hardware rehearsal below.
- A pending display looks like a freshly paired display without content. The green button stays an ordinary BLE
  visit and never waits for the Internet.
- Test public egress, either or both transports down, relay reboot, broker restart, stale retained payloads, a
  lost transfer and a TLS reconnect during a BLE firmware transfer.
- Rehearse the release pair: the first managed-capable relay firmware through its local web UI, then relay and display
  firmware assigned in Politburo, a rollback to the previous relay image, and one old and one new display. [Rollout and
  fallback](deployment.md#firmware-rollout)

**Gate 2:** one bench relay and two displays enroll, receive central content and report applied frames, through
a VM running Politburo and RMQTT from the [runbook](install-debian.md).

Politburo now has a content library, template editor, draft E1002 preview and relay default assignment.
The relay page compares the broker-acknowledged revision with reported relay acceptance for each stream. It shows
the latest reported settings and display-list refusal, separates pending pairings and labels retained presence.
The v1 content acceptance report has no refusal reason field.
Use the [local bench runbook](bench.md) for checkout-based integration with RMQTT before the Gate 2 hardware run.

## Phase 3 · Settings and fleet status

The Fleet page summarizes each enrolled relay, including broker presence, firmware, delivery and pairings.
An observed relay status older than three configured heartbeat intervals marks the relay missing.
Approved display status shows check-in time, power with how long a display has run on battery, settings adoption and storage or application of the relay's
reported central revision. A later storage report preserves the last confirmed panel application.
Relay policy saves report the invalid form field and validate the full MQTT record and inherited BLE settings before
committing the update.
Firmware rollout compares assigned and reported package digests on Fleet and relay pages. Approved displays show
their reported version against the assigned package for their model.
Relay and display names follow the shared hostname rule. The relay page warns about dots and underscores until
the relay and display firmware rollout catches up.

- Central relay settings (time zone, hostname, NTP server, OLED timeout, reporting intervals, Wi-Fi profiles, admin
  token hash, firmware assignment) and display policy (power mode, battery and USB check-in, jitter, refresh, admin
  token hash), in the relay's settings revision; the approved display list has its own. Displays inherit
  the relay's WPA-Personal profiles; warn when that leaves them none.
- Politburo uses fingerprint-confirmed adoption and the last confirmed interval for missing-sign deadlines.
  Fleet and relay status show unknown until Politburo can prove the cadence.
- The despot can create, rename and delete empty sites and assign relays on their detail pages. Fleet groups by
  site, with relays without a site last. The site totals count missing signs and relays with pending content or settings,
  including revisions that are still queued. Linux tests cover site membership, auditing and the summary counts.
- Remove a sign with the existing BLE **Remove**, then mark it retired in Politburo. Its observations stay in history.

## Phase 4 · Backups and operations

- Politburo implements archive history, configurable 30-day retention and audited despot-only downloads. Pruning keeps
  each active relay's latest. Hardware integration still needs the relay uploader and a restore rehearsal.
  Restore stays on the relay's admin UI. A restore on
  new hardware reuses the archived credentials; keeping the old unit off the network is the operator's responsibility.
- Paste-ready commissioning commands verified on a disposable VM and one relay. Operating manual for site staff,
  the despot and the host team. [Deployment plan](deployment.md)
- Rehearse failed-hardware replacement, stolen-relay replacement, a database-only restore with journal replay and a
  full VM rollback with the despot's review. Document compromise redeployment.

The [operating manual](operator.md) and [database-only restore procedure](install-debian.md#database-only-restore)
are available for the pilot. Review and rehearse the procedures on the bench. Qualify RMQTT 0.25.0 once it includes
the Will ACL fix, including a rerun of the broker integration suite.

## Later

Per-sign blank retirement and lost or stolen sign-off, staged firmware rollout across relays, automation and
per-sign exceptions, when deployment experience calls for them.

## Acceptance checks

| Scenario | Evidence |
|---|---|
| Internet-facing device listeners | A relay verifies MQTT TLS and pins the device HTTPS certificate. The device port exposes only device routes. Wrong-target access is denied. |
| Cold boot and TLS memory | Local UI and BLE work while NTP is unavailable. The managed connections start after sync and reject invalid certificates. Repeated TLS reconnects during BLE traffic leave adequate internal heap, stack and PSRAM headroom. |
| Enrollment closed or interrupted | The window gates new pending requests. Approval applies once to the selected request. Enrolled relays can continue uploading. Retries preserve the candidate pin and active mode. |
| One or both channels fail | Display check-in and cached central state still work, including the green button. Managed settings and content cannot be changed locally. Uploads and pending desired state retry over their own transports. |
| Reboots or concurrent writes | Failed durable writes leave the previous effective state usable. A stale HTTP edit fails. An old PUBACK cannot erase newer pending work. |
| One default and policy, multiple signs | Each approved sign checks in independently, and delivery status identifies the relay and sign. A sleeping sign cannot block the others. |
| Settings and cadence | Confirm relay acceptance and display adoption. Existing local overrides cannot replace managed settings. An unconfirmed change cannot incorrectly shorten a missing-sign deadline. |
| Central Wi-Fi change | A bad profile set reverts to the last working set and is reported. Displays inherit the relay's Personal profiles. |
| Revoke a connected relay | The despot must enter a reason and relay ID. Reconnection is denied and the live MQTT session is kicked immediately. A failed kick remains visible and retryable. |
| Relay archive and restore | Uploads are automatic and scoped to their relay. Configurable 30-day pruning keeps the latest usable active-relay snapshot. Local restore works when Politburo is unavailable. A replacement board restored from the archive reconnects with the archived credentials and its signs check in without pairing. |
| Database recovery | Restore a Turso snapshot taken before a relay revoke and replay the current VM-local journal. The revoked credential remains denied. |
| Full VM recovery | Boot with public device access fenced and review later revocations manually. Confirm that an uncertain restored credential stays denied until replaced. |
| Firmware from Politburo | A relay fetches its assigned image and display package over device HTTPS, refuses a wrong digest or project, restarts at a quiet moment and reports a rollback without retrying that image. Displays of the package's model update over BLE. |
| Broker and revision recovery | Rebuild current retained state after a broker restart, with relays republishing their status. A restored database issues time-based revisions above a relay's accepted content and settings marks. |
