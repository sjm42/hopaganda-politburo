# Politburo implementation plan

**Agreed scope.** Politburo is the sole policy authority for managed relays and displays. One default and one
display policy per relay cover the first installation. Relays enroll over device HTTPS on a configured nonstandard
port, use a shared MQTT broker over TLS, and upload backups automatically over HTTPS. Both listeners can be
Internet-reachable. Standalone installations retain local authoring and settings. Managed devices keep cached policy
during outages. The green button still checks in immediately over BLE. Relay restore stays local. A one-day-old
Politburo snapshot is an acceptable recovery point. The VM holds all live authority, including revocations.
The [decision record](decisions.md) settles the open design questions and takes precedence over older wording.

## Starting point

| Repository | Baseline for implementation |
|---|---|
| hopaganda | Public introduction and operator guides. The standalone 1.0.0 release is the documented hardware baseline. |
| hopaganda-proto | Bounded v1 Content and Report codecs, managed revision comparison, JSON and BLE link support. The MQTT table is broader than deployed firmware. |
| hopaganda-render | Shared typed-document renderer, E1002 profile, optional PNG and build-time branding. |
| hopaganda-relay | Subscribes only to its own default `set`, `set/json` and `set/text`, assigns local revisions and publishes relay-level acceptance/status. It tracks stored and applied frames per sign locally and renders one common default. |
| hopaganda-display | Bonded BLE check-in, durable frame storage, physical refresh and later reporting. Latest work also carries power state and relay settings. A reordered BLE `Hello` requires matching relay/display protocol builds. |
| hopaganda-politburo | Design documents. The Linux service, database, HTTP routes and deployment artifacts are unimplemented. |

The current checkout baseline is protocol and renderer 1.2.0, relay 1.2.2 and display 1.1.2. The latest bench
record includes two displays on one relay. Record the sibling revisions and lockfiles again when starting the pilot
build. The pilot is smaller than the fleet anticipated after a company-wide adoption: 4–7 sites with 2–6
displays per site, usually 2–3. Use 20 relays and 100 displays as a host simulation target to leave room for
growth. That target measures server and broker load only.
[Updated checkout versions and Linux results](https://github.com/sjm42/hopaganda-proto/blob/master/development/milestones.md#2026-12-19--standalone-checkout-after-the-dependency-refresh)

## 0. Qualify relay TLS and PSRAM on the bench

- Start this work alongside the Linux service. Use ESP-IDF's mbedTLS with TLS 1.3 enabled for both managed
  connections: ESP-MQTT for the broker and `esp_http_client` for device HTTPS. Prove MQTT against the stock broker
  first and confirm TLS 1.3 in a handshake capture, then an HTTPS request to the self-signed device endpoint with the
  first certificate captured for pinning. Put mbedTLS buffers in PSRAM and wait for the first successful SNTP sync.
  NTP is available at the sites. Record internal heap, PSRAM and stack headroom while a BLE firmware transfer runs.
  [Relay implementation spec](https://github.com/sjm42/hopaganda-relay/blob/master/notes/firmware-design.md#managed-tls-and-psram-implementation-spec)
- Rehearse the manual relay update through its existing local web UI on the internal network. Verify one old
  and one new sign against the release pair before migrating a site. Deliver sign firmware over the last
  usable BLE link before changing its required protocol. The network team can arrange site access and reach
  the relay Wi-Fi for maintenance. Use local sign maintenance Wi-Fi or USB if the BLE update route breaks.
  [Rollout and fallback](deployment.md#firmware-rollout)

## 1. Prove the write path and channel split on Linux

- Start one Rust 2024 binary on Debian. Use Tokio, Axum and server-rendered Tera templates packaged with the binary.
  Use `thiserror` for typed failures, `anyhow` at process boundaries, `tracing` for structured logs and
  `serde`/`serde_json` for JSON. Use a maintained MQTT 3.1.1 client and one shared RMQTT broker.
- Use embedded Turso Database from the first migration, starting with the tested 0.8.4 release and a locked
  local Rust dependency. Start with `turso` 0.8.4, the `pure-rust-crypto` feature and default features disabled.
  Keep the database on the VM's local disk. Let one application task own writes and
  snapshots. Use ordinary WAL mode, `synchronous=FULL`, and explicit foreign-key enforcement. Leave cloud
  sync and experimental storage modes outside the pilot. Take daily local snapshots with `VACUUM INTO`, publish
  only completed copies and restore-test them before installation. Turso 0.8.4 passed an outbox and snapshot
  smoke test, including abrupt process exit before and after commit. Qualify migrations, restore and interrupted
  writes with the actual Politburo schema.
  [Turso 0.8.4 compatibility](https://github.com/tursodatabase/turso/blob/v0.8.4/COMPAT.md)
- Require TLS 1.3 on both HTTPS listeners and HTTP/1.1 on both.
  The broker runs stock and accepts TLS 1.3 and 1.2. Use rustls
  with the maintained AWS-LC provider and standard TLS 1.3 suites. C libraries are acceptable where Rust offers
  no mature equivalent. Use RustCrypto's Argon2id and SHA-256 crates for application password hashing and digests.
  Keep HTTP/2 and TLS early data disabled. Verify that both managed relay client paths
  negotiate TLS 1.3 with the broker and the device listener. [Debian runbook](install-debian.md)
- Use `hopaganda-proto` for validation/encoding and `hopaganda-render` with `proto,png` for preview. Build the
  durable content and config stores, edit-version checks, default assignment, outbox and two simulated relays.
  Build the simulated relays on the relay crate's host-testable core so the simulator cannot drift from firmware.
  Issue revisions as `max(now in ms, last + 1)` so a restored database issues higher revisions by itself.
  Persist exact payload bytes and issued time so retries of a revision are identical. Coalesce obsolete entries,
  publish in order per topic, and compare the acknowledged generation before clearing pending work.
- Put device HTTPS routes on the configured nonstandard port. Give the despot UI and archive retrieval a separate
  HTTPS listener with optional public exposure. Keep broker control endpoints private. Bootstrap the despot account
  through the service CLI and exercise login and authenticated writes. A console password reset invalidates sessions.
- Prove retained content/settings and progress reporting through the isolated MQTT owner. Test against a disposable
  TLS broker with exact per-relay authentication and ACLs. Use an authenticated HTTPS request to compare
  accepted revisions after enrollment or restore. Keep normal content, settings and credentials delivery over
  MQTT. Run Politburo and the broker on one VM as one unit.
  [Pilot MQTT mapping](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot)

## 2. Enroll and prove managed authority on hardware

- Provision local infrastructure Wi-Fi and the device URL. Stage the first self-signed HTTPS certificate as a
  candidate pin. Let the despot open a 15-minute window for new enrollment requests. Show the relay-generated
  six-digit code on both GUIs. The despot compares the code and relay ID and clicks **OK** on the pending row.
  Offer the relay's existing display names, Wi-Fi profiles and token hashes for import as initial central values.
  Issue a 32-byte device HTTPS bearer token and a separate MQTT username and password to the approved pending
  session. Store both hashed. Rotation is by re-enrollment in the pilot. Commit managed state and
  the pin only after verifying both connections. Preserve the previous working mode on failure.
  Use static broker accounts in early development, then connect a provisioning adapter to the approval workflow.
- Preserve the last accepted central directive and settings through outages and restart. Disable policy changes
  through the local editor, MQTT authoring and the physical recovery AP while managed. Keep diagnostics, emergency
  connectivity repair and local archive restore. An explicit local decommission/reset is a separate workflow.
- Reuse physical BLE pairing, submit the association over device HTTPS for Politburo approval and use the single
  shared rendering for all approved E1002 signs. A sign awaiting approval looks like a freshly paired sign with no
  content yet. Publish approved associations and display names on the retained `relay/R/displays` topic, separate
  from settings.
  Persist the mapping from the central content revision to the BLE offer revision
  and fingerprint before reporting delivery. Require matching display evidence to advance application.
- Implement Relay revoke as a separate despot confirmation requiring the device ID and a reason. Persist the
  revocation in a small VM-local journal outside Turso. Deny MQTT and HTTPS credentials, then kick the live
  session immediately using the broker's authenticated loopback API.
  Keep an outstanding kick retryable, and report when disconnection is confirmed.
- Use the green button for an immediate ordinary BLE visit. The relay can serve the latest approved state it has
  without blocking on the Internet. On reconnect converge with central content and settings, and republish all
  retained relay and display status. Test public egress, one or both transports down, a relay reboot, a broker
  restart, a stale retained payload and a lost transfer.
- Keep link/IP-based Wi-Fi profile failover. Retry MQTT and HTTPS independently on a working network. An optional
  gateway ping is a diagnostic. Add bounded Wi-Fi-only recovery only if a reproducible local network stack fault
  needs it, and keep whole-relay restarts for supervision failures.

## 3. Enforce settings and prove fleet status

- Give relay operating settings and one display policy per relay an independent central revision. Cover relay
  time zone, reporting intervals, infrastructure Wi-Fi profiles and admin token hash, plus display power mode,
  battery and USB check-in intervals, jitter, refresh policy and admin token hash. Displays inherit the relay's
  WPA-Personal profiles. Keep infrastructure Wi-Fi distinct from advertised guest Wi-Fi. Stage a central Wi-Fi
  change: keep the last working set and revert if the broker is unreachable within a bounded time. Report a local
  emergency repair as a network override for the despot to adopt or replace.
- Add a managed flag to the BLE Welcome settings flags. A managed display drops and locks local values and reports
  an empty local-field mask. Use that mask and a matching fingerprint to confirm adoption. Update every sign to
  managed-capable firmware over BLE before its relay switches to managed mode. Treat older firmware as
  incompatible rather than silently accepting local precedence.
- Change an interval while a sign is asleep. Use its last confirmed interval for failure detection until the new
  settings are adopted. Include Auto power mode, jitter, stale retained reports and old local overrides in tests.
- Add the editor, E1002 base-frame preview and site-grouped status tab. Summarize missing signs, pending content
  and settings, connectivity and firmware versions against known-good baselines. Show observation times and
  distinguish unknowns from faults. Verify the summary with the simulated fleet.
- Remove a sign with the existing BLE **Remove** and physical removal, and mark it retired in Politburo. Per-sign
  blank retirement and the lost or stolen sign-off are deferred to a later milestone.

## 4. Collect backups and make the pilot operable

- Upload full relay archives automatically over HTTPS on enrollment and after durable changes to restorable
  configuration or bonds. Coalesce changes, deduplicate identical archives, and retry the latest with bounded
  backoff. Test interrupted uploads, identical retry after a lost response and reboots with an upload pending.
  The despot can retrieve the file privately and set archive retention, which defaults to 30 days. Keep an
  active relay's latest usable archive when pruning. Restore through the relay's local admin UI. A restore on new
  hardware gives a functionally identical relay that reuses the archived credentials. Keeping the old unit off
  the network is the operator's responsibility.
- Deliver paste-ready installation and commissioning commands. Cover broker accounts and ACLs, HTTPS trust,
  local network setup, device approval and display pairing. Verify them on a disposable VM and one relay.
  Produce an operating manual for site staff, the despot and the host team. [Deployment plan](deployment.md)
- Take daily Turso snapshots on the VM. Include the journal and other Politburo state in any host-managed VM
  snapshot. Rehearse failed hardware replacement, stolen-device replacement and both kinds of server recovery.
  Recover identity, credentials and BLE bonds from the local archive for failed hardware.
  For lost or stolen hardware, revoke the old identity and enroll a replacement with fresh device credentials
  and BLE pairings. The despot can give the new relay the same site, content and policy.
  Replay the live journal after a database-only rollback. A full VM rollback calls for a manual despot review
  of revocations since the restored point. Keep device access and publications fenced during recovery. Confirm
  approvals, desired state and the highest accepted content and settings revisions before normal operation.
  Firmware rollback must preserve managed restrictions or take the unit out of managed service first.
- Document a clean compromise redeployment with replacement server keys and relay credentials, local re-enrollment
  and exposure review for uploaded relay archives. Keep recovery from a normal outage separate from this procedure.
- Add per-sign retirement, firmware distribution, automation and per-sign exceptions when deployment experience
  calls for them.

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
