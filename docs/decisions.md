# Pilot design decisions

Decisions taken on 2026-12-20 after the readiness review of the Politburo, protocol and relay specifications.
Other documents follow this record. Where they disagree, this record wins until they are corrected.
[Implementation plan](implementation-plan.md)

## Fleet size

4–7 sites with 2–6 displays each, usually 2–3, is the fleet anticipated if the system is adopted across the
company. The pilot itself is smaller. Use 20 relays and 100 displays as the host simulation target.

## Relay TLS (D1, D2)

- The relay uses ESP-IDF's mbedTLS through esp-tls for both managed connections: ESP-MQTT for MQTT and
  `esp_http_client` for device HTTPS. `CONFIG_MBEDTLS_SSL_PROTO_TLS1_3=y` is set. TLS 1.2 stays compiled in for
  standalone connections. With no version preference the client offers both and negotiates TLS 1.3 with a TLS 1.3
  server. ESP-MQTT 1.2.0 exposes no version setting.
- TLS buffers go to PSRAM through mbedTLS's external-memory allocation and dynamic buffers. Measure the placement on
  the board.
- During enrollment the relay captures the first device HTTPS certificate in a verification callback, shows its
  full fingerprint in the local GUI and pins it after approval. The operator GUI shows the expected fingerprint.
- A pure Rust TLS client stays a later research topic and does not gate the pilot.
- C libraries are acceptable where Rust offers no mature equivalent. The server uses rustls with the AWS-LC provider.
  Both maintained rustls providers (AWS-LC and *ring*) contain C and assembly, and RMQTT 0.24.0 compiles in AWS-LC on
  Linux whatever Politburo chooses.

## Central settings and credentials (D3, D4, D8)

- Credentials may travel over the per-relay MQTT connection: it is TLS-protected, authenticated and limited to that
  relay's topics by the broker. Backup archives still go over HTTPS.
- Politburo owns, per relay:
  - the relay's infrastructure Wi-Fi profiles,
  - the relay's time zone, hostname, NTP server, OLED timeout and reporting intervals,
  - the relay's admin token,
  - the display admin token,
  - display names (hostnames),
  - the display timing and power settings.
- Admin tokens travel and are stored as PBKDF2 hashes (`TokenHash`). Politburo takes the plain token once in its
  GUI and keeps only the hash.
- Displays always inherit their relay's Wi-Fi profiles. Displays support WPA-Personal only, so a relay's Enterprise
  profiles are left out of the display list. A site whose relay uses only Enterprise networks gives its displays no
  maintenance Wi-Fi. The despot sees that as a warning on the relay.
- The first network join stays local, since a relay needs a network before it can enroll. A central Wi-Fi change is
  staged:
  1. The relay keeps its last working profile set.
  2. It reverts to that set if the new set cannot reach the broker within a bounded time.
  3. It reports the outcome.
- A local override of the Wi-Fi, made on the relay's page or through the recovery AP, is reported to Politburo. The
  despot adopts it into the central settings or replaces it. The staged rule protects the relay from both. No other
  setting and no content can be overridden locally: wrong Wi-Fi is the one thing Politburo cannot repair.
- When a relay enrolls, it offers its current display names, Wi-Fi profiles, token hashes, time zone, hostname, NTP
  server and OLED timeout. The despot can import
  them as the initial central values.
- Device credentials:
  - a random 32-byte bearer token for device HTTPS,
  - a separate MQTT username and password,
  - both stored hashed on the server.

  Rotation happens only through re-enrollment in the pilot.
- On BLE, a Welcome settings flag tells a display that its relay is managed. The display drops and locks its local
  values and reports an empty local-field mask. That empty mask, plus a fingerprint matching the record offered, is
  the adoption evidence. [Link](https://github.com/sjm42/hopaganda-proto/blob/master/docs/link.md#display-settings)

## Revisions after a database restore (D5)

Politburo issues content and settings revisions as `max(now in Unix milliseconds, last issued + 1)`. Revisions are
already u64 on the wire. A database restored from an older snapshot then issues higher revisions by itself. The
HTTPS recovery exchange becomes a check of the relay's accepted high-water marks before publishing resumes. Fence
publishing for a relay whose reported mark is ahead of Politburo's clock.

## Scope and storage (D6, D7, D9, D10)

- **D6.** Defer per-sign retirement and the lost or stolen sign-off. In the pilot a sign is removed with the
  existing BLE **Remove** and physical removal, and Politburo marks it retired.
- **D7.** Turso 0.8.4 is the database, behind a thin storage layer, with snapshot restores rehearsed early.
- **D9.** A sign that is paired but not yet approved looks the same as a sign that has just been paired locally and
  has no content yet. No new display state.
- **D10.** A relay submits each new display pairing with an authenticated device HTTPS request, as it does its own
  enrollment. The submission is idempotent: it carries the display's ID, model, firmware and current name, and
  the reply is pending, approved or rejected. Approved display associations and their names travel on a separate
  retained `relay/R/displays` topic with its own revision. Approving a display or renaming it does not bump the
  settings revision.

## Pairing from Politburo (D12)

- **D12.** The despot can pair a display from Politburo: the display's code goes to the relay in a one-time
  `relay/R/command`, never retained, and a display that enrolls in that window is approved at once. Typing the code
  proves the despot read it from the display, so pairing and approval happen in one place. The code lives only in
  that command: Politburo keeps a request row without it, logs nothing of it, and `Debug` output hides it. The
  relay's local pairing remains, with approval in Politburo as in D10, for when Politburo or the broker cannot be
  reached or the person on site has no Politburo login. A request approves one display, only on its own relay,
  only while its window may be open or, for a display the relay reported enrolling, within a day.

## Remote relays over LoRa (D13)

- **D13.** A relay paired over LoRa with an enrolled one is enrolled without the despot's approval. The despot trusted
  the bridge, and pairing takes its admin token and a
  code from the remote relay's own screen. The remote relay gets no credentials, as the bridge
  has to speak for it anyway. A relay the despot removed must not slip back in, so a pairing carries a mark derived
  from its key, and the relay stays out until the mark changes. The relay keeps its own Wi-Fi, so those
  passwords do not travel over LoRa. LoRa is never a fallback for a relay's own connection.
- **D14.** Firmware for remote relays travels over a Service Wi-Fi that somebody brings along, not over LoRa: an image
  would take hours of airtime. The relay looks for that network only while firmware waits. The assignment, with the
  file's digest, comes over the authenticated LoRa link, so the network need not be trusted, and the relay's download
  token opens its own firmware files only. Everything else stays on LoRa during a visit. One default network serves all
  remote relays, because whoever visits brings the same phone; a relay can have its own.
- **D15.** The bridge is updated first. A bridge understands the LoRa packets of its own and earlier versions; a remote
  relay is not expected to understand an older bridge. Politburo holds a remote relay's image back until its bridge
  runs that version.
- **D16.** Approving a relay accepts the displays it has, and those of the relays behind it. Each was paired by a code
  read from its screen, each LoRa pairing took a code from the remote relay's, and the form shows them all. Three kinds still wait
  for the despot: a display paired later on the relay itself, one rejected or removed there before, and one that is
  approved on another relay. A remote relay the bridge has not heard from is named on the form and joins later; its
  displays wait too, as nobody has seen them.

## Relay replacement from backup

A backup restored on new hardware gives a functionally identical relay:
- the same identity, credentials, profiles and BLE bonds,
- MQTT and device HTTPS credentials reused as they are,
- no re-enrollment and no new pairing.

The old unit is broken or kept off the network. That is the operator's responsibility. Politburo does not detect
two units with one identity. A stolen relay is the different case: revoke it and enroll a new identity.

## Politburo and the broker

Politburo and RMQTT run on the same VM as one unit. The broker authenticates through Politburo, so new MQTT logins
fail while Politburo is down. Politburo queues publications while the broker is down. Signs keep working on cached
state either way.

Relays republish all their retained status records on every MQTT connect. The broker keeps retained messages in RAM
only, so a broker restart would otherwise lose fleet status until the next change. That is a handful of small
messages per relay. Each record carries its observation time, so Politburo treats an unchanged republish as the
same evidence and it does not move a sign's last-seen time.

## TLS versions (D11)

- Politburo's direct HTTPS listeners accept TLS 1.3 only. The operator listener can use loopback HTTP behind
  an HTTPS proxy on the same VM.
- The broker runs stock RMQTT 0.24.0. Its rustls safe defaults enable TLS 1.3 and TLS 1.2, and no setting or Cargo
  feature removes TLS 1.2, so refusing it would need a source change. We do not make one.
- Relays offer TLS 1.3, so managed MQTT negotiates TLS 1.3. TLS 1.2 under rustls offers only forward-secret AEAD
  suites. A handshake capture on the VM shows the negotiated version, as in the
  [runbook](install-debian.md#start-and-verify-the-broker).

## Contract review (gate 0)

Taken on 2026-12-20 when reviewing the phase 0 contracts in
[device-api.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/device-api.md),
[mqtt.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot),
[link.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/link.md#display-settings) and
[enrollment.md](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md#managed-mode-states-draft).

- **Firmware comes from Politburo** for relays and displays. Politburo stores the files and names, in each relay's
  `relay/R/config`, the display package to offer and the relay image to run. The relay fetches both over device
  HTTPS with its pinned certificate and device token, checks size and SHA-256, and installs the relay image
  whatever its version, so Politburo can roll back. An image that does not confirm itself after restart is rolled
  back by the bootloader and reported; the relay does not retry that file. Local OTA by URL remains only in the
  recovery AP, for repair.
- **Revoked or outage.** The broker refuses every login while Politburo is down, so refused MQTT credentials alone
  are an outage. After 10 minutes of refusals the relay asks the device listener; only its refusal of the device
  token means revoked.
- **Decommissioning** is a local action with the admin token and a typed confirmation. The relay keeps content,
  displays and bonds, stops sending the managed flag and unlocks local authoring. Politburo is not told; the
  despot revokes or removes the relay there.
- **Staged Wi-Fi** reverts after 10 minutes without reaching the broker.
- **Restoring a standalone archive** returns the relay to standalone. Local administrators with the admin token and
  physical access are trusted; the despot sees the status change.
- **A pending enrollment lives in RAM.** A reboot abandons it and leaves the previous mode.
- **Displays unlock** their settings at the first check-in without the managed flag.
- **Reporting intervals** are central: heartbeat 10–3600 s, telemetry 60–86400 s.
