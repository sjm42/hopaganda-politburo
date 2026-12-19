# Central service design

Politburo owns managed desired content and delivery history. The database is the authority for one default per
relay in the first release. The broker distributes directives over MQTT and carries relay reports. Relays render
defaults and serve BLE check-ins. A sign retains its last picture and continues to talk to its bound relay.
[Implementation plan](implementation-plan.md)

## Authority and storage

| Record | Purpose |
|---|---|
| Relay | Stable logical ID, active device ID and client binding, approval, name/site, capabilities and availability |
| Display | Stable logical ID, device ID, bound relay, panel profile, firmware and last observed check-in |
| Content | Stable object ID, name, typed authoring values, edit version and meaningful update time |
| Assignment | One content object as each relay's default. Multiple relays may select the same object. |
| Desired | Current relay operation, central revision, issued time and exact encoded payload |
| Publication | Latest pending operation per relay topic, including retained deletions, with a generation for acknowledgement |
| Delivery | Latest relay acceptance and per-sign storage/application evidence, observation time and latest revision-specific error |
| Audit | Actor, action, resource ID, revision and time. Keep credential values and full payloads out of operational logs. |

Commission relays manually and use their existing local BLE enrollment. A relay's default applies to all of its
bound displays. Use an explicit `Blank` for blank content. Decide the initial central default during commissioning.
A retained deletion only removes the broker copy. Removal or revocation also needs an explicit change to device
access. Offline signs can continue to show their last pixels.

Keep human names separate from wire IDs. A replacement relay can deliberately preserve the old device ID through the
firmware backup flow. Treat restored brokers and credentials as separate recovery concerns. Per-display assignment
and centrally approved display enrollment can follow when needed.

## Proposed integration contract

Use JSON over HTTPS. Displayable text, guest Wi-Fi values and QR contents are intended for public view at the
installation. Operators may read and preview those values. Protect administration, update authority and credentials
that grant infrastructure access. Keep infrastructure credentials out of content records.

| Operation | Behaviour |
|---|---|
| POST `/api/v1/content` | Create typed content with a human-readable name |
| GET or PUT `/api/v1/content/{id}` | Inspect an authorized view or replace an object |
| PATCH `/api/v1/content/{id}` | Later automation can merge selected fields into an existing object |
| PUT `/api/v1/relays/{id}/default` | Select the object that the relay's signs inherit |
| GET `/api/v1/relays/{id}/status` | Desired revision, relay acceptance, last contact and fallback state, with per-sign progress |

1. Authenticate and authorize. Use a strong edit ETag with `If-Match` on object updates. Compare it in the same
   transaction that writes the new version. A stale validator gets 412. A current, identical submission preserves
   the edit version, timestamps and affected relay revisions. A name-only edit can change the object version
   without allocating a relay revision. [HTTP conditional requests](https://www.rfc-editor.org/rfc/rfc9110.html#name-if-match)
2. Resolve and validate affected relays, including the complete 4,096-byte wire record and renderability. Use the
   shared renderer with the destination profile and assets. Label a preview as a reference when branding or
   renderer identity is unknown. A renderability error rejects the edit for all affected relays before commit.
3. Commit content, desired state, audit metadata and pending publications together. Return after durable acceptance
   and expose delivery separately. An edit during an outage can supersede an earlier pending edit.
4. Publish the exact latest payload for each relay. Track broker acknowledgements separately from device acceptance
   and reconcile from the database after reconnect. [MQTT](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md)
5. Track each sign's last confirmed central application using a report from its assigned relay based on the
   display's greeting. Preserve the last confirmed applied revision during newer acceptance, storage or failure.
   Identical pixels can adopt a newer stored revision without advancing the last applied revision. A display can
   also show a local maintenance screen or overlay, so this is evidence about the last confirmed content frame.

A password change is a normal edit, with an overnight window and eventual delivery. Retain the normal check-in
cadence. Automated rotation can follow through a password-only PATCH scoped to one object. Keep SSID, labels, logo
choice and layout while merging the new passphrase.

## Local fallback and handback

A managed relay normally serves the most recent usable Politburo default. A relay administrator can save a temporary
local default when Politburo is unavailable. Store it separately from the last accepted central directive and
revision. Reject fallback writes by the content token, standalone MQTT or an unauthenticated caller. Central
authoring and approved assignments stay intact.

The relay establishes Politburo availability from a fresh, relay-scoped synchronization reply. A broker connection
or retained MQTT record alone is insufficient. While the relay awaits reconciliation it can continue serving a
saved fallback. On a fresh reply confirming the current central default, make that default effective and clear the
fallback together. Accept an unchanged central revision at handback. Leave the local fallback in place if the
reply is missing, invalid, stale or cannot be rendered, and show the reason. A local save can race with handback.
Check fallback permission again when committing the save, so an editor left open during recovery cannot replace
the restored central content. Displays pick up the restored default on their normal check-ins.
[Pilot MQTT synchronization](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot)

The relay allocates its own BLE offer revisions, including on switches between central and local content. Only a
confirmed local frame revision and fingerprint with a known central origin can advance that central revision's
delivery status. Keep temporary local edits out of central content and report their activation as status.

## Operator interface

Start with content edit and preview, relay default selection, and a per-relay view of each sign's delivery. Show
desired revision, relay acceptance, stored frames, last confirmed application and last observed check-in separately.
Show when local fallback is active and when the relay has yet to confirm handback. Published or retained status
may describe earlier observations. Show observation time and mark unknown or delayed signs without treating a sleeping
sign as a delivery failure.

Later work can add HTTPS enrollment with confirmation codes, display approval and rejection, per-display settings and
firmware management. Central settings need a separate policy for existing local field overrides.
