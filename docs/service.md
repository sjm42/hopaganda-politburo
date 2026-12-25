# Central service design

Politburo owns managed desired content, settings and delivery history. The database is the authority for one
content default per relay and the settings distributed to relays and signs. One shared broker carries managed
traffic for all sites. Relays render defaults and serve BLE check-ins. A sign retains its last picture and
continues to talk to its bound relay.
[Implementation plan](implementation-plan.md) · [Decision record](decisions.md)

## Authority and storage

| Record | Purpose |
|---|---|
| Site | Name and relay membership for the fleet summary |
| Relay | Stable logical ID, active device ID and client binding, approval, site, firmware, capabilities and availability |
| Display | Stable logical ID, device ID, name (hostname), bound relay, panel profile, firmware, inventory state and last observed check-in |
| Content | Stable object ID, name, typed authoring values, edit version and meaningful update time |
| Assignment | One content object as each relay's default. Multiple relays may select the same object. |
| Desired | Current relay operation, central revision, issued time and exact encoded payload |
| Settings | Desired relay settings including infrastructure Wi-Fi and admin token hash, relay-distributed display defaults, independent revision and device acknowledgements |
| Associations | Approved displays per relay with their names, under their own revision |
| Publication | Latest pending operation per relay topic, including retained deletions, with a generation for acknowledgement |
| Delivery | Latest relay acceptance and per-sign storage/application evidence, observation time and latest revision-specific error |
| Firmware | Stored display packages and relay images by SHA-256, size, product, model, version, build and upload time. The file each relay offers its displays and the image it runs, as part of its settings revision. |
| Archived relay backup | Relay ID, upload time, archive format/firmware, size and digest, with the original archive stored separately |
| Audit | Actor, action, resource ID, revision and time. Keep credential values and full payloads out of operational logs. |

Enroll relays over HTTPS and approve them in Politburo. Use physical BLE pairing for displays and central approval
before admitting a display to managed delivery. The despot can type a display's code in Politburo, which opens the
relay's pairing window and approves the display that pairs in it ([D12](decisions.md#pairing-from-politburo-d12)). A relay's default applies to all of its approved signs. Use an
explicit `Blank` for blank content. Select the initial default in Politburo before switching to managed mode.
A retained deletion only removes the broker copy. Removal or revocation also needs an explicit change to device
access. Offline signs can continue to show their last pixels.

Keep human names separate from wire IDs. Politburo assigns display names. At enrollment it can import the names
already set on the relay. A replacement relay restored from its archive keeps the old device ID and credentials.
A stolen relay is revoked and a fresh relay is enrolled with its own
identity, credentials and BLE pairings. The despot can reuse the old site's content and operating policy on the new
relay. Keep per-display assignments and per-display settings overrides outside the first release.

## Device transport

| Channel | Jobs |
|---|---|
| MQTT over TLS | Retained content, operational settings including Wi-Fi credentials and token hashes, approved associations, device presence, delivery and configuration reports. Explicit small, typed commands can be added later with IDs and expiry. |
| Device HTTPS on a configured nonstandard port | Enrollment and approval, credential issue, pending display pairings, automatic relay backup uploads, the revision check after a restore and firmware downloads for relays and their displays. |
| Separate operator listener | Despot GUI, pending enrollment approval, operator API and archive retrieval. Direct HTTPS or loopback HTTP behind HTTPS nginx. |
| BLE | Physical pairing, settings, content, firmware and status between each relay and its own signs |

MQTT and device HTTPS must be reachable by relays, including from sites using the public Internet. The operator
GUI is served only on its own listener. Keep broker callbacks private. MQTT and device HTTPS use separately scoped
credentials for each relay. During deliberate enrollment stage the first self-signed device HTTPS certificate as a
pin. The operator GUI opens new enrollment for 15 minutes and shows the code and relay ID on each pending row.
The despot compares them with the relay's local GUI and clicks **OK**. Only the approved pending session can
collect operational credentials. When enrollment is closed, backup uploads and other enrolled operations continue
on the same HTTPS listener. [Enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md) · [Deployment](deployment.md)

Require TLS 1.3 on the device listener and when Politburo terminates operator HTTPS. The stock broker accepts
TLS 1.3 and 1.2, and relays negotiate TLS 1.3 with it. Serve both Politburo listeners with HTTP/1.1. In operator
loopback HTTP mode, nginx terminates browser HTTPS and the session cookies remain Secure.
Use rustls with the AWS-LC provider and its standard TLS 1.3 suites on the server. Keep early data disabled.
Use Rust libraries for application-side password hashing and digests. The relay uses ESP-IDF's mbedTLS with TLS
1.3 for both connections. Qualify the exact certificates and protocols on the relay before deployment.
[rustls providers](https://docs.rs/rustls/latest/rustls/crypto/) · [Relay TLS spec](https://github.com/sjm42/hopaganda-relay/blob/master/notes/firmware-design.md#managed-tls-and-psram-implementation-spec)

Use the shared broker's retained records for routine reconciliation. Issue content, settings and association
revisions as `max(now in Unix milliseconds, last issued + 1)`, so a database restored from an older snapshot
issues higher revisions by itself. Use an authenticated HTTPS exchange during enrollment and recovery to compare
the relay's accepted revisions with Politburo's. Fence publishing to a relay whose accepted mark is ahead until
the despot reviews it. Credentials may travel over the per-relay MQTT connection, which is TLS-protected,
authenticated and limited to that relay's topics. Keep backup archives and image binaries out of the broker.

Politburo and the broker run on one VM as one unit. The broker authenticates through Politburo, so new MQTT logins
fail while Politburo is down. Politburo queues publications while the broker is down. Relays republish all their
retained status records on every MQTT connect. Each record carries its observation time, so an unchanged republish
is the same evidence and does not move a sign's last-seen time.

### Broker threat notes

The pilot accepts a known RMQTT 0.24.0 gap: the broker skips the publish ACL when dispatching a client Will.
A relay client must still authenticate. A holder of valid relay credentials, such as a stolen relay before
revocation, could affect other topics. Revoke a lost or stolen relay immediately and check the disconnect
result. Qualify 0.25.0 with the broker integration suite once it ships the upstream fix.
[Upstream Will ACL fix](https://github.com/rmqtt/rmqtt/commit/2aef42cf43)

## Proposed integration contract

Use JSON over HTTPS. Displayable text, guest Wi-Fi values and QR contents are intended for public view at the
installation. Operators may read and preview those values. Protect administration, update authority and credentials
that grant infrastructure access. Keep infrastructure credentials out of content records.

Politburo has one local administrator account named `despot`, with access to all central operator actions.
Relay accounts are separate device identities. Bootstrap and reset the despot password from the server console.
Use standard password storage, rate-limited login and a cookie session for the UI. Keep browser writes protected
against forged requests and invalidate sessions after a reset. External SSO is outside the pilot.
[Authentication guidance](https://cheatsheetseries.owasp.org/cheatsheets/Authentication_Cheat_Sheet.html)

| Operation | Behaviour |
|---|---|
| POST `/api/v1/content` | Create typed content with a human-readable name |
| GET or PUT `/api/v1/content/{id}` | Inspect an authorized view or replace an object |
| PATCH `/api/v1/content/{id}` | Later automation can merge selected fields into an existing object |
| PUT `/api/v1/relays/{id}/default` | Select the object that the relay's signs inherit |
| GET or PUT `/api/v1/relays/{id}/settings` | Read or set managed relay settings and its display defaults |
| GET `/api/v1/relays/{id}/status` | Desired revision, relay acceptance, connectivity and per-sign progress |
| GET `/api/v1/status` | Fleet exceptions grouped by site, based on the expected inventory and the latest observations |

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

### Phase 1A API

Use `GET /login` for the despot login form. For a script, preserve its login cookie and POST the form fields
`username`, `password` and `csrf` to `/login` as URL-encoded form data. Use the subsequent session cookie for
operator requests. `GET /api/v1/session` returns the token to send in `X-CSRF-Token` on API writes. Cookies are
secure, HTTP-only and same-site. Sessions expire after eight hours and are discarded on server restart. Login
admits at most five attempts per 30 seconds across the one account and runs one password check at a time.

`POST /api/v1/content` takes a JSON object and returns 201, a `Location` and an `ETag`. For example:

```json
{
  "name": "Workshop lobby",
  "operation": "set",
  "template_id": 1,
  "template_revision": 1,
  "values": {"text": "Welcome to the workshop"}
}
```

For `blank` or `remove_override`, submit just `name` and `operation`. Removal returns the relay to its welcome
screen. GET and PUT on the object URL return its ID, normalized authoring fields, version, Unix
millisecond update time and strong `ETag`. PUT takes the same body as POST. Supply the returned tag in
`If-Match`. Missing, stale and malformed preconditions return 428, 412 and 400 respectively. The API requires
an explicit version tag, and a weak validator cannot match. A no-op keeps the ETag and timestamps. The HTTP
JSON limit is 16 KiB, and the complete v1 Content limit is 4,096 encoded bytes.

`PUT /api/v1/relays/{id}/default` takes `{"content_id": 1}` and returns the selected ID and desired revision.
Only console-registered relays can receive content. Selecting another object with identical authoring values
preserves the effective relay revision. Each changed default has a globally increasing revision and immutable
encoded bytes. The wire timestamp is UTC Unix seconds. The database keeps the corresponding issue time in
milliseconds and the MQTT outbox coalesces to the most recent revision per relay.

`GET /api/v1/content/{id}/preview.png` renders the stored object using the built-in E1002 profile and assets.
`POST /api/v1/content/preview.png` takes the same body as content creation and validates and renders an unsaved
draft. Both PNG responses carry `X-Hopaganda-Preview: reference`. A removal directive has no standalone preview.

Politburo records a relay acceptance when the topic relay, reporting relay and target agree and the revision was
issued to that relay. A retained v1 report supplies the revision with an unknown observation time. A live v1
report can supply a receipt time, and relay status can supply its own observation time. Broker acknowledgement
records the published revision and clears the matching outbox generation. Panel application is reported through
display status. The device port keeps `GET /health` and serves the managed routes below.

### Phase 1B device interface

The device API lives under `/device/v1` on its own HTTPS listener. The open window gates enrollment requests.
A new attempt replaces the prior attempt for a relay. Pending attempts and unconfirmed credentials expire after
15 minutes and are discarded on a server restart. Collect is repeatable until confirm. Only the device and MQTT
credential digests persist. [Shared device API](https://github.com/sjm42/hopaganda-proto/blob/master/docs/device-api.md)

The despot opens the window, compares the relay code and device certificate fingerprint, selects imports,
and approves or rejects on `/manage`. Imported display rows remain pending until approved. Declining Wi-Fi
import creates an editable policy draft if no Wi-Fi is available. Politburo issues its first config when the
despot supplies valid profiles. The retained display list includes approved names and their BLE bond marks.
A display paired again awaits approval for its new bond. A rename, approval or withdrawal advances the display
list revision independently of settings. Settings and relay observations are available on the relay's operator page.

Config and display lists use separate retained QoS 1 streams. Each transaction stores the exact published bytes
with the issued revision. A broker acknowledgement clears only the matching outbox generation. Relay and
display status keep the device's observation time, with unknown time shown explicitly. Retained availability
is advisory and carries no transition time. New storage evidence preserves the last confirmed panel application.

Device backup uploads are opaque JSON archives. Politburo checks `Content-Digest` and the relay ID in
`state.device`, durably stores the bytes and returns 201 for a new latest digest or 200 for a repeat. Firmware
is uploaded on `/manage`, validated as an HGFW display package or an ESP32-S3 relay app image, and assigned in
relay policy. A relay may download only file digests named by its current or previous issued config. The
download supports a single HTTP byte range.

A bridge lists its [remote
relays](https://github.com/sjm42/hopaganda-proto/blob/master/docs/device-api.md#remote-relays) and enrolls them on the
strength of its own enrollment. `managed_relays` holds the bridge, the pairing mark and whether the bridge still lists
the relay. A remote relay's credential digests are random, so nobody can sign in as it. The broker's permission
callback grants an active bridge the topics of its active, listed remote relays at each operation. Revoking a remote
relay disconnects its bridge once, which connects again and learns of the removal. A revoked relay can regain its
identity through direct enrollment with fresh despot approval.

Each bridge can hold eight unrevoked remote relay enrollments. Politburo checks the limit when a bridge enrolls a
relay or takes over an existing enrollment. Unlisted enrollments still count. Revocation frees a slot while preserving
the relay's history. On upgrade, a bridge already over the limit keeps its enrolled relays and needs room before it
can take on another.

The bridge uploads a remote relay's backups under that relay's ID. A remote relay fetches firmware itself, over its own
Wi-Fi or the Service Wi-Fi, with a token that Politburo makes for it and puts in its config. The token opens the firmware
route alone, for the files that relay's config names, and works while its enrollment does. Its use is noted as the last
visit. The table `service_wifi` holds the default network, and `managed_relays` a relay's own. Both are secrets in the
database and its snapshots, like the relays' Wi-Fi profiles.

A revision check fences publication when the relay has accepted a revision above the last issued on any stream.
The fence survives restart. Review the relay's state before clearing the fence on its operator page. Revocation
denies the device token and broker credentials immediately after the journal is synced. Politburo retries the
broker management call until it confirms the session is offline. Preserve the journal on database restore.
[Host recovery](deployment.md#local-and-host-recovery)

## Managed settings and check-in cadence

Use an independent settings revision per relay. Politburo publishes the relay's operational settings and one display
policy that it will send over BLE:
- relay: time zone (blank is the server's), reporting intervals, infrastructure Wi-Fi profiles and admin token hash;
- displays: power mode, battery and USB check-in intervals, jitter, refresh policy and admin token hash.

Displays always inherit their relay's Wi-Fi profiles. Displays support WPA-Personal only, so Enterprise profiles
are left out of their list. Warn the despot when that leaves a relay's displays with no maintenance Wi-Fi.
Display names come from the association records. Politburo takes admin tokens once in its GUI and stores and
publishes only the PBKDF2 hash. Managed settings take precedence over local values.

The first network join is local. Stage a central Wi-Fi change: the relay keeps its last working profile set,
reverts if the new set cannot reach the broker within a bounded time, and reports the outcome. A local
override, made on the relay's page or through the recovery AP, is on the same trial and reported, and the despot adopts
or replaces it: saving the relay's settings sends them again then, even unchanged. Visitor Wi-Fi
shown on the signs is separate content with no authority over the network the relay joins.

Validate a complete bounded settings record before the relay persists and acknowledges it. Reuse the BLE settings
exchange. Compare the display's reported settings fingerprint to the exact record offered to that sign, which can
include its hostname. Track desired, relay-stored and display-stored settings separately from content. A rollback,
restart or broker loss preserves last usable settings.

The current display firmware gives local overrides precedence and reports their field mask. Add a managed flag to the
BLE Welcome settings flags. A managed display drops its local values, locks its settings page and reports an empty
local-field mask. That empty mask with a fingerprint matching the offered record is the adoption evidence. Legacy
signs unable to enforce it are incompatible with full management. Update them over BLE before the relay becomes
managed. Keep standalone precedence available
when the sign is deliberately decommissioned or reset.
[Existing display settings exchange](https://github.com/sjm42/hopaganda-proto/blob/master/docs/link.md#display-settings)

Calculate lateness using the last **confirmed effective** policy, with its battery or USB interval, jitter and
operating slack. A shorter interval is pending until the display adopts it. With Auto power mode, last observed
external power can change while a sign sleeps. Use a conservative bound from both intervals when the power state is
uncertain. Power loss, maintenance and abnormal-restart backoff can still interrupt normal check-ins.

## Managed operation during outages

A managed relay continues serving the last usable central content and settings through outages and reboots.
Disable the local editor, standalone MQTT authoring and local policy writes in managed mode. Keep the protected
physical recovery AP for restoring connectivity and the existing local backup restore path. Reconcile restored
devices with the enrolled authority before adopting newly restored policy or exposing it as current.

Keep the green-button check-in. It asks the relay for the current approved work just like a timed check-in, and
never changes management policy. Normal sign operation uses BLE and cached relay state, so a failed Internet request
cannot block the visit. The next live MQTT delivery updates what the relay serves. The relay maps each central
directive to its local BLE offer revision and fingerprint before reporting confirmed application.

## Fleet status

Plan for the fleet anticipated after a company-wide adoption: 4–7 sites with 2–6 displays each, usually 2–3. The
pilot is smaller. One site can contain several relays. Keep a summary tab
grouped by site, with an exceptions view and links to the affected relay and sign. Include:

| Exception | Evidence |
|---|---|
| Relay unavailable or stale | Broker presence, last live observation and last observed content and settings revisions |
| Sign missing or late | Expected inventory and last observed check-in, compared with last confirmed effective cadence. Distinguish never seen, settings unconfirmed, a late sign and an unreachable relay. |
| Content pending or failed | Central desired revision, relay acceptance, sign's latest stored and applied content, and any reported render or refresh error |
| Settings pending | Desired relay revision, last accepted relay revision and the sign's last confirmed record fingerprint and timing source |
| Firmware needs attention | Last reported relay or sign version versus the configured baseline for that product/model. Distinguish unknown version and an unset baseline. |
| Device needs attention | Low battery or maintenance state when reported. Give the observation time and leave unavailable fields unknown. |

The despot manages sites in **Sites** and assigns each relay to one site or **No site** on its detail page.
Move all relays out of a site before deleting it. Site and membership changes are audited. Fleet lists named sites
by name and puts relays without a site last, as **No site**, or as **All relays** while no site exists. Each group counts approved signs past their confirmed check-in deadline
and relays with content or settings awaiting publication or acceptance.

A new BLE association enters pending inventory through the relay. Keep approved devices visible during outages and offer an
explicit retire action for removed signs. A pending sign looks the same as a freshly paired sign with no content.
Unknown cadence does not suppress an older content or settings mismatch.
Retained status is previous evidence and does not advance last-seen time. A device can show the right
pixels without a new panel cycle. Use a matching reported applied fingerprint when available to distinguish
equivalent pixels from an actual content mismatch.

The despot assigns firmware per relay: the relay image and the display package it offers. Status compares each
device's reported version with that assignment and shows the relay's package state (fetching, ready, pending,
running, invalid or rolled back). [Firmware packages](https://github.com/sjm42/hopaganda-proto/blob/master/docs/device-api.md#firmware-packages)

Relay management lists stored files newest upload first, with upload time, version, build (the first four bytes of
the image's ELF SHA-256, as devices report it) and the number of relay policies using each file. Identical bytes are
one file. A file no policy names can be deleted; one in use cannot. A policy can follow **Latest** for either kind:
the highest version, the newest upload among equal versions. Each new upload of that kind publishes a new settings
revision to the relays following it. An older version uploaded later never replaces the latest, because relays
install whatever image their policy names, older ones included.

## Retire a sign

**Deferred beyond the pilot.** In the pilot a sign is removed with the existing BLE **Remove** and physical
removal, and the despot marks it retired. The design below stays for a later milestone.

The despot retires an individual sign. Mark its approved binding as **Retiring**, and stop delivery of the relay's
normal default to that sign. Keep its authenticated BLE route long enough to deliver a blank frame to that sign
alone. Suppress the status overlay for the retirement frame. Confirm the blank was applied, then clear the pairing
and preserve blank pixels across sleep or restart until deliberate re-enrollment. Persist the transition, retry it
after interruption, and bind its acknowledgement to the retiring display's approved association.

The existing BLE `Removed` path clears content and shows the enrollment screen. Retirement needs an explicit
managed retirement capability to leave a blank panel. Keep an offline sign in **Retiring** with blank unconfirmed.
The fleet summary keeps that row visible until the relay confirms blanking and disassociation or until the despot
signs the unit off as lost, stolen or otherwise unavailable. Sign-off closes the active alert and removes the unit
from operational lists while recording **blank unconfirmed** in history. Withdraw its approval and prevent
automatic readmission on a late check-in. Require a new explicit pairing and approval if it returns.

## Revoke a relay

The despot opens a separate confirmation view showing the relay ID, site and affected signs. Require a reason and
typed relay ID to submit. Record the relay ID, credential generation, actor, time and reason in a durable
append-only file on the same VM, outside the main Turso database. Store identifiers and metadata only.

Use the file as a deny list for both MQTT and device HTTPS. Sync each append before reporting a successful
revocation. Load it before admitting relays on startup or database restore. Keep device access fenced if the
configured journal is unavailable during recovery. After persisting a revoke, immediately disconnect the live
MQTT session through RMQTT's bearer-protected loopback management API. Reconcile the journal and pending
disconnects before reopening device access after a restart. Verify the target is no longer online. Show the difference between confirmed
disconnection and a kick still pending due to a broker/API fault. A new session cannot authenticate with revoked
credentials. Readmission requires deliberate re-enrollment and new credentials.

Revocation stops network access. The relay and signs may keep previously cached content. For a planned removal
where blank screens matter, retire and confirm the signs before revoking their relay.
[Broker management setup](install-debian.md#configure-the-broker)

## Relay backup archive

The relay automatically uploads its existing full, versioned backup over device HTTPS after enrollment and
after durable changes to restorable configuration or BLE bonds. Debounce bursts, skip identical snapshots, and
retry the newest archive when the service returns. An ordinary content edit or check-in does not schedule an upload.
Export a consistent snapshot and release device state locks
before sending it. Bound the raw request to the current 256 KiB relay archive limit. Verify the archive identity
against the authenticated relay and treat repeat uploads of the same digest as the same snapshot. Acknowledge
only after durable storage. Store the original bytes and record the archive version, digest and timestamp.
Keep collection and retry status visible to the despot.

The relay page lists archive size, upload date and firmware from the archive metadata. Legacy entries without
recorded firmware show an unknown version until the same archive is uploaded again. Archive downloads require
the despot session and a CSRF token. Every download records the archive ID and relay in the audit log.

Set `backup_retention_days` in Politburo's TOML to override the 30-day default. Politburo checks retention at
startup and hourly, keeping the latest archive of every active relay. Zero days keeps only those latest
archives. The retention job also removes unindexed backup files older than the cutoff.

Set `backup_quota_bytes` to cap each relay's retained archive history. The default is 16 MiB per relay, and the
minimum is 256 KiB. A bridged upload counts toward both the remote relay's quota and the bridge's total uploads.
When upgrading, Politburo attributes existing archives to the recorded bridge, if any. Politburo returns 429 for
a new snapshot that would exceed either quota, keeping the existing backups available. A repeat of the latest
digest still succeeds. Age-based retention frees space for future uploads.

Device HTTPS credentials permit upload for their own relay. Archive download and retirement are despot operations
on the private UI. Restore stays on the relay's local admin UI, including replacement-hardware restore. Keep a
recovery copy available when Politburo is down. The MQTT protocol can accommodate an archive of this size, but the
relay currently uses a 16 KiB MQTT outbox and the normal MQTT payloads are small. HTTPS gives the archive its own
body limit, retry and durable acknowledgement. [MQTT packet format](https://docs.oasis-open.org/mqtt/mqtt/v3.1.1/os/mqtt-v3.1.1-os.html)

Relay archives contain infrastructure Wi-Fi and broker credentials, authentication data and BLE bonds. Limit archive
read and export through the application to the despot. Store original archives with restricted file permissions on
the trusted host and protect off-host copies under the site's usual infrastructure backup controls. Record upload
and download events without payloads. Keep the archive opaque in the UI. Include potentially exposed relay
credentials and BLE bonds in the compromise redeployment checklist.

Politburo's embedded Turso database is separate from the relay archives. Its owning process creates a daily
`VACUUM INTO` snapshot on the VM. Restore to a new file with the service stopped and retain the current
revocation journal. A full VM snapshot captures the journal at that point. After a full VM rollback, the despot
reviews later revocations before reopening device access. An operator can inspect a separate snapshot with
another compatible tool. Keep alternate tools off the live database. [Restore procedures](deployment.md#local-and-host-recovery)

A local archive restore on new hardware gives a functionally identical relay: identity, MQTT and device HTTPS
credentials, network configuration and bonds. It needs no re-enrollment or pairing. The old unit is broken or kept
off the network, and that is the operator's responsibility. For theft, revoke, enroll a fresh device and pair the
displays again. A restored relay compares its accepted revisions with Politburo and adopts the current retained
state. Local restore cannot edit the central assignment.

Firmware for managed relays and their displays comes from Politburo over device HTTPS.
