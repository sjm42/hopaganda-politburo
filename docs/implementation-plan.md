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
| hopaganda-proto | Bounded v1 Content and Report codecs, managed revision comparison, JSON, BLE link and display settings record. The managed MQTT payloads and device HTTPS interface are not yet specified. |
| hopaganda-render | Shared typed-document renderer, E1002 profile, optional PNG and build-time branding. |
| hopaganda-relay | Standalone relay 1.2.2 plus the USER button fix and recovery AP exit. Its portable core (`Relay<S>` over the `Store` trait, `Relay::mqtt`) builds and tests on Linux. |
| hopaganda-display | Display 1.1.2: bonded BLE check-in, relay settings with local fields, maintenance on request, resumable BLE firmware. |
| hopaganda-politburo | Phase 1A Linux content write path. |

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
| B · Central service | hopaganda-politburo | Now, with phase 1A | Existing v1 Content and Report; lane A from phase 1B |
| C · Relay firmware | hopaganda-relay | Now, with the TLS trial | Lane A before managed mode |
| D · Display firmware | hopaganda-display | Phase 2 | Lane A's BLE managed flag |

During phase 0, lane A adds to `hopaganda-proto` without changing existing public APIs, so lanes B and C keep
building. Lane C keeps the portable relay core's public surface stable while lane B's simulator uses it; a planned
change is announced with the new signatures first.

## Phase 0 · Contracts (lane A)

Write each contract as a protocol document with fictional test vectors, and as types and codecs in
`hopaganda-proto` behind its `json` feature where JSON is the encoding. Proposed encodings: JSON for device HTTPS
bodies and for the managed MQTT settings, association and status payloads; the existing v1 Postcard records for
content (`relay/R/set`) and acceptance (`relay/R/reported`). Confirm them in the contract review.

1. **Device HTTPS interface** (`docs/device-api.md`): routes, bodies, status codes, limits, retries and
   authentication for:
   - enrollment request, pending poll and one-time credential collection,
   - pending display pairing submission and its pending, approved or rejected reply,
   - backup upload,
   - revision check after enrollment or restore.

   Credentials: 32-byte bearer token for device HTTPS; separate MQTT username and password.
2. **Managed MQTT payloads** (`docs/mqtt.md`):
   - `relay/R/config`: relay settings, including Wi-Fi profiles and admin token hash, and the display defaults.
   - `relay/R/displays`: approved associations and names.
   - `relay/R/config/reported`: accepted revisions, errors and the Wi-Fi outcome.
   - `relay/R/status` and `relay/R/availability`.
   - `relay/R/display/D/status`: check-in, held fingerprint, local-field mask, timing source, last confirmed
     content, observation time.

   Revisions are `max(now in Unix ms, last + 1)`. State the size limits.
3. **BLE managed flag** (`docs/link.md`): Welcome settings flag 4, the display feature bit that announces support,
   the locked-settings behaviour and the empty local-field mask as adoption evidence. Add vectors.
4. **Relay managed-mode states** (`docs/enrollment.md`): standalone, pending, managed, managed offline, revoked
   and decommissioned. Cover what is stored, what each state locks (editor, REST, MQTT authoring, recovery AP
   writes), transitions, and how backup restore and factory reset interact with them.

**Gate 0:** protocol tests pass with all features and without default features; vectors decode independently;
the user reviews the documents. Lane B then implements phase 1B and lanes C and D start phase 2.

## Phase 1 · Server core and relay TLS (parallel)

### 1A · Write path on Linux (lane B, starts now)

- One Rust 2024 binary for Debian. Tokio, Axum and server-rendered Tera templates packaged with the binary.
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

### 1B · Device interface and managed topics (lane B, after gate 0)

- Device HTTPS routes per `device-api.md`. The enrollment window opens for 15 minutes from the operator GUI.
- Publish `relay/R/config` and `relay/R/displays`; ingest the reports. The broker auth callback on loopback
  (`/mqtt/auth`, `/mqtt/acl`) checks client ID, credentials and topic scope against the database.
- Relay revoke: despot confirmation with relay ID and reason, VM-local append-only journal outside Turso,
  credentials denied, live session kicked through RMQTT's loopback API, kick retryable and its state shown.

### 1C · Relay TLS trial (lane C, starts now)

Use ESP-IDF's mbedTLS with TLS 1.3 for both connections: ESP-MQTT and `esp_http_client`. Keep the trial out of
the normal standalone paths. Connect to a stock RMQTT broker and confirm TLS 1.3 in a handshake capture. Make one
HTTPS request to a self-signed endpoint with the first certificate captured in a verification callback. Put mbedTLS
buffers in PSRAM. Require SNTP before opening either connection. Record internal heap, PSRAM, the largest free
block and stack margins while a BLE firmware transfer runs. Treat a BLE controller assert as a failure.
[Relay TLS spec](https://github.com/sjm42/hopaganda-relay/blob/master/notes/firmware-design.md#managed-tls-and-psram-implementation-spec)

**Gate 1:** Politburo publishes content to simulated relays through a TLS broker and survives restarts. The relay
completes both TLS connections on the board with recorded headroom.

## Phase 2 · Managed mode on hardware (lanes B, C, D)

- **Relay (C):** managed state machine and persistence, enrollment client with certificate pin, credential storage,
  intake of `config` and `displays`, pending display pairings over HTTPS, status republish on every connect, locks
  on local authoring and policy writes, staged Wi-Fi changes with revert, mapping from central content revision to
  BLE offer revision and fingerprint. Diagnostics, emergency connectivity repair and local archive restore stay
  available.
- **Display (D):** the managed flag: drop and lock local values, lock the settings page, report an empty
  local-field mask. Ship it to every display over BLE before its relay becomes managed.
- **Politburo (B):** enrollment approval with the six-digit code and fingerprint, import of the relay's names,
  Wi-Fi profiles and token hashes, display approvals, issued credentials, provisioning through the auth callback.
- A pending display looks like a freshly paired display without content. The green button stays an ordinary BLE
  visit and never waits for the Internet.
- Test public egress, either or both transports down, relay reboot, broker restart, stale retained payloads, a
  lost transfer and a TLS reconnect during a BLE firmware transfer.
- Rehearse the release pair: relay update through its local web UI, display firmware over the last usable BLE
  link before a protocol change, and one old and one new display. [Rollout and fallback](deployment.md#firmware-rollout)

**Gate 2:** one bench relay and two displays enroll, receive central content and report applied frames, through
a VM running Politburo and RMQTT from the [runbook](install-debian.md).

## Phase 3 · Settings and fleet status

- Central relay settings (time zone, reporting intervals, Wi-Fi profiles, admin token hash) and display policy (power
  mode, battery and USB check-in, jitter, refresh, admin token hash), each with its own revision. Displays inherit
  the relay's WPA-Personal profiles; warn when that leaves them none.
- Adoption from the reported fingerprint and empty local-field mask. Use the last confirmed interval for missing-sign
  deadlines until a change is adopted. Test Auto power mode, jitter, stale reports and old local overrides.
- Editor, E1002 base-frame preview and site-grouped status: missing signs, pending content and settings,
  connectivity and firmware versions against baselines, with observation times and unknowns shown as unknown.
  Verify with the simulated fleet.
- Remove a sign with the existing BLE **Remove** and mark it retired in Politburo.

## Phase 4 · Backups and operations

- Automatic archive upload after enrollment and restorable changes: coalesced, deduplicated, retried with backoff,
  scoped to the relay. Despot-only download. Retention 30 days by default, keeping each active relay's latest.
  Restore stays on the relay's admin UI. A restore on new hardware reuses the archived credentials; keeping the old
  unit off the network is the operator's responsibility.
- Paste-ready commissioning commands verified on a disposable VM and one relay. Operating manual for site staff,
  the despot and the host team. [Deployment plan](deployment.md)
- Rehearse failed-hardware replacement, stolen-relay replacement, a database-only restore with journal replay and a
  full VM rollback with the despot's review. Document compromise redeployment.

## Later

Per-sign blank retirement and lost or stolen sign-off, firmware distribution through Politburo, automation and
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
| Broker and revision recovery | Rebuild current retained state after a broker restart, with relays republishing their status. A restored database issues time-based revisions above a relay's accepted content and settings marks. |
