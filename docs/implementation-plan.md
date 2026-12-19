# Politburo implementation plan

**Agreed scope.** One shared default per relay, manually commissioned relays, and local BLE pairing. A relay
administrator may edit the default during a Politburo outage. Politburo takes authority back when it returns.
Guest Wi-Fi details and other screen content are public at the premises. An overnight password update follows
normal sign check-ins. The [operator questions](#decisions-for-the-operator) record the remaining choices.

## Starting point

| Repository | Baseline for implementation |
|---|---|
| hopaganda | Public introduction and operator guides. The standalone 1.0.0 release is the documented hardware baseline. |
| hopaganda-proto | Bounded v1 Content and Report codecs, managed revision comparison, JSON and BLE link support. The MQTT table is broader than deployed firmware. |
| hopaganda-render | Shared typed-document renderer, E1002 profile, optional PNG and build-time branding. |
| hopaganda-relay | Subscribes only to its own default `set`, `set/json` and `set/text`, assigns local revisions and publishes relay-level acceptance/status. It tracks stored and applied frames per sign locally and renders one common default. |
| hopaganda-display | Bonded BLE check-in, durable frame storage, physical refresh and later reporting. Latest work also carries power state and relay settings. A reordered BLE `Hello` requires matching relay/display protocol builds. |
| hopaganda-politburo | Design documents. The Linux service, database, HTTP routes and deployment artifacts are unimplemented. |

The 2026-12-19 documentation review started at Politburo `f514ace`, proto `3272cab`, renderer `8d80c7e`,
relay `a9c97aa`, display `13a1d3c` and project docs `59a8a06`. Firmware and protocol also had working-tree
changes, including version bumps and Cargo dependency updates. Record the actual sibling revisions, package versions
and lockfile state when selecting the pilot baseline. Bench evidence covers one relay and one display.
[Updated checkout versions and Linux results](https://github.com/sjm42/hopaganda-proto/blob/master/development/milestones.md#2026-12-19--standalone-checkout-after-the-dependency-refresh)

## 1. Prove the write path on Linux

- Start one Rust 2024 service on Debian. Proposed stack is Tokio/Axum for HTTP, SQLite through a small repository layer
  and a maintained MQTT 3.1.1 client. Review client TLS, SUBACK and PUBACK handling before selecting the crate. Use
  a dedicated broker and the service manager. Keep a single active writer for the pilot.
- Reuse `hopaganda-proto` for validation/encoding and `hopaganda-render` with `proto,png` for preview. Keep
  transport code outside the content transaction. Model default selection and no-op detection in the content layer.
- Add database migrations, test fixtures for two relays, edit-version checks, content/default assignment and
  durable outbox. First drive the same edit path from a request test with a fake publisher, then from a disposable
  TLS broker with simulated relays. Persist exact payload bytes and issued time so retries of a revision are identical.
- Serialize publishing per topic and compare the acknowledged generation before clearing pending work. Coalesce
  obsolete entries. On reconnect, reconcile from the database in the same worker. Preserve deletion work and a
  retired-topic inventory to clean a restored broker. A failed publication stays retryable after a process restart.
- Use a dedicated managed root. Reuse `relay/R/set` for the one retained central default and the v1 Content record.
  Implement relay-scoped synchronization for fresh authority checks. Keep central progress and per-sign observations
  under each relay's scope, so manual ACLs need only a relay identity. Freeze the small status and sync payloads
  before implementing both adapters. [Pilot MQTT mapping](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot)

## 2. Bring one managed relay and sign through the whole path

- Add explicit, durable managed mode with a staged local commissioning path. Configure a verified TLS broker,
  a distinct relay account and a central default. Test synchronization and keep the original standalone state until
  commissioning commits. Reuse the local BLE pairing and single shared rendering path.
- Persist central desired state, temporary local fallback and the origin of the current BLE offer separately.
  Central revisions belong to Politburo. BLE frame revisions belong to the relay. Carry forward the relay's
  frame sequence from standalone and allocate a new local revision as effective content changes. A relay can
  restore an unchanged central revision after a newer local edit without copying local revision numbers upstream.
- Route the existing local editor to fallback only when the relay lacks fresh authority and sees a valid admin
  token. Keep standalone MQTT authoring disabled in managed mode. The proposed default keeps a saved fallback
  across relay restart while disconnected. Validate and durably commit handback only
  after a fresh synchronized central snapshot can render. Reject a stale revision or a conflicting equal revision.
- Reuse the same compressed default frame for every bound E1002. Keep offer and chunk handling tied to the
  admitted revision and fingerprint. Save the central-origin mapping before offering a frame, and match stored and
  applied BLE evidence against it before reporting. A fallback frame with a coincidentally similar revision never
  acknowledges central content. An identical image may advance stored progress with no new applied revision.
- Prove in the lab that a relay can accept a central default, continue serving cached content, show an admin local
  edit while Politburo is down, and restore the same central revision with the broker still up. Repeat when a newer
  central revision exists, the relay reboots offline, or a BLE transfer is interrupted. Use a second relay or a
  simulator to confirm isolation. No display firmware change is expected for managed content delivery.

## 3. Make the pilot operable

- Add the authenticated edit, preview and status UI over the same API. Preview the actual E1002 base frame and
  warnings. Record renderer/layout and asset identity before claiming exact base-frame parity. Show the last
  confirmed content frame with observation time.
- Deliver a paste-ready Debian and relay commissioning runbook before pilot installation. It will cover the pinned
  package/service installation, broker accounts and ACLs, TLS trust, relay settings, local BLE pairing and a known
  test publication. Supply commands with named site variables, expected output and rollback steps. Verify them on
  a disposable VM and one relay before use at the site. [Deployment plan](deployment.md)
- Rehearse relay replacement and server recovery. Stop publication on backup rollback, restore broker policy from
  approved inventory, reconcile central content and the highest accepted revision with each relay, and republish
  after the operator confirms the desired state. Quarantine unreachable relays until their floor is known. A relay
  rollback must preserve managed restrictions, or the relay must be deliberately taken out of managed service
  before installing older firmware.
- Follow actual operator demand for per-sign targeting, automated password updates, HTTPS enrollment, automated
  authorization, central display settings and OTA. The relay pilot keeps those out of the first implementation.

## Acceptance checks

| Scenario | Evidence |
|---|---|
| Commit succeeds while broker is down | API accepts durably. Restart both services and rebuild an empty broker from the database. Only the latest queued update for each topic is published. |
| Broker up, Politburo down | The relay recognizes the outage. Only the configured relay admin can save fallback content. Cached central state is preserved. |
| Politburo returns | A fresh reply restores the central default even when the central revision did not change. An old retained publication cannot clear fallback. A newer central default is used when available. |
| Reboots or concurrent writes | Failed durable writes leave the previous effective state usable. A stale HTTP edit fails. An old PUBACK cannot erase newer pending work. |
| One default, multiple signs | Each sign checks in independently, and delivery status identifies the relay and sign. A sleeping sign cannot block the others. Local fallback frames cannot count as central application. |
| Refresh, no-op adoption and late reporting | Failed BUSY refresh remains unconfirmed. Identical pixels can advance the stored revision with no panel cycle. Late progress cannot regress a newer confirmed application. |
| Manual deployment and recovery | The runbook works from a clean VM. Cross-relay writes and subscriptions are denied. A restored database cannot start publishing below a relay's accepted central revision floor. |

## Decisions for the operator

1. **What counts as an outage from the relay operator's perspective?** Proposed starting point is to allow a local
   save after 90 seconds without Politburo, then resume central content on the first successful reconciliation.
   Should a relay admin be able to override a healthy Politburo for urgent notices?
2. **How should an offline local edit age?** Proposed behaviour is to survive a relay reboot and last until
   Politburo returns. If the relay stays isolated all weekend, should Friday's local message still be on the sign?
   If the site Wi-Fi is down too, must the relay's physical recovery AP offer the editor?
3. **What should a relay show when first commissioned?** Should an operator explicitly pick an existing Politburo
   default, or should the first commissioning import what the relay already shows? Proposed starting point is to
   preview and select the central default before switching.
4. **Who can act centrally?** Can one internal operator role edit, commission and revoke in the pilot? Is there an
   existing reverse proxy or identity provider we should use? Who is responsible for a backup restore?
5. **How would you notice a stale sign?** Is a simple per-sign last check-in and last applied revision list enough,
   or should the overnight editor see a morning exception summary? How many relays and signs are expected at the
   first installation?
