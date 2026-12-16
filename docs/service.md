# Central service design

## Authority and storage

Politburo owns managed desired state and the public integration API. A dedicated MQTT broker distributes state and carries reports. No raw broker credentials for content integrations. Keep the broker replaceable. Store durable state on the VM. Database engine and HTTP framework remain implementation choices.

| Record | Purpose |
|---|---|
| Relay | Base MAC, name, optional location, approval, identity binding, credentials, bridge assignment, capabilities, online status |
| Display | Base MAC, assigned relay, approval, hardware capabilities, power policy, orientation and independent configuration revision |
| Content | Stable logical object ID, typed fields, template revision, meaningful update time |
| Assignment | Shared object, inherited default, explicit override or blank |
| Delivery | Effective per-target revision, latest requested publication, accepted, transferred and applied revisions, fingerprint and last error |
| History | Revision, actor, events and timing. Avoid saving superseded passwords in event history. |

Keep stable names separate from wire IDs. A display can move only through reassociation. On removal drop active overrides by default. Keep useful delivery history separately.

## Proposed integration contract

Use JSON over HTTPS. The initial workflow is manual. A later scheduled job may update one password with a token scoped to that content object. No network-controller integration is assumed.

| Operation | Behaviour |
|---|---|
| POST `/api/v1/content` | Create typed content with a human-readable name |
| GET or PUT `/api/v1/content/{id}` | Inspect or replace an authorized object |
| PATCH `/api/v1/content/{id}` | Merge selected fields into existing content, validate the whole result |
| PUT or DELETE `/api/v1/displays/{id}/assignment` | Assign an object or resume inheritance |
| PUT `/api/v1/relays/{id}/default` | Select the shared object new signs inherit |
| GET `/api/v1/displays/{id}/status` | Desired and reported progress, last contact and warnings |

For a guest Wi-Fi object, an illustrative PATCH body is `{"password":"example-rotated-passphrase"}`. Map this authoring field to the wire passphrase. Preserve SSID, labels, logo choice and layout. Never send a delta to a relay.

1. Authenticate and authorize. A rotation token cannot enroll hardware, export configuration or trigger OTA. Calculate the complete resulting object. Preserve revisions and timestamps on an identical submission.
2. Resolve affected displays, including defaults across relays. Validate capabilities, size and layout. Use the same [renderer](https://github.com/sjm42/hopaganda-render) and branding as the intended relay for preview. Keep user-supplied multilingual text literal where required.
3. Persist the object and effective desired revisions along with recoverable pending publication work. Return success only after durable acceptance. Do not wait for a panel or for MQTT. Use consistent [HTTP errors](https://github.com/sjm42/hopaganda-relay/blob/master/docs/api.md).
4. Publish the newest full state per target and independently track settings. Reconcile after interruption or broker replacement, even if the original last publication was lost. Clear obsolete retained state. Resolve database rollback before encrypting or issuing lower revisions.
5. Update last known physical application only from display reports. A display may have completed a refresh and disconnected before the next report. Keep older reports in history without regressing current state.

Password changes are infrequent, typically monthly to quarterly and overnight. No expiry, coordinated midnight activation, priority redraw, mass emergency action or guaranteed immediate delivery. Network credentials must remain valid for the intended operational window.

## Operator interface

Show pending identities, confirmation codes, display approval and rejection, per-relay defaults, name and site metadata, orientation, server-provided timing, supported layouts, exact preview and per-sign diagnostics. Only authorized operators may revoke clients or change management policy. Revocation disables credentials and active access where possible. No mandatory wipe.

Show expected cadence, last check-in, desired versus applied revision, latest reason and battery state. Start with online within two expected intervals, delayed through four and offline after four, allowing jitter and a sensible floor for development. Treat this as a display health estimate separate from broker availability.

After local development OTA, plan a catalogue of compatible firmware by product, hardware target, semantic version, size and digest. Validate provenance separately. Allow same-version reinstall or newer versions. Keep rollback available. No firmware hosting service exists yet.
