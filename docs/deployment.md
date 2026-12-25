# Reference deployment on Debian

One shared MQTT broker serves all sites. Relays open outbound connections directly to MQTT over TLS and to the
Politburo device HTTPS listener. A separate operator listener serves the GUI and API. It supports TLS directly
or loopback HTTP behind nginx on the same VM. Keep broker-to-service control endpoints private.
[Service design](service.md) · [Paste-ready Debian runbook](install-debian.md)

The Linux service implements the device interface, managed MQTT topics and broker callbacks. Use the
[Debian runbook](install-debian.md#build-and-set-up-politburo) for installation and recovery. Hardware managed
mode still requires the coordinated firmware rollout.

## Network and installation

1. Place Politburo and the broker on one Debian VM or equivalent managed host and run them as one unit. The
   broker authenticates through Politburo, so new MQTT logins fail while Politburo is down.
   Give each a service identity and
   persistent storage for database, certificates and backups. Keep the application database and broker control
   endpoints off public listeners.
2. Give device HTTPS a stable DNS name and configured TCP port, 63749 by default. Use operator TLS on 65317
   for access through a tunnel or on a management network. With nginx, both operator TLS fields are omitted
   and the HTTP backend stays on loopback. Browser cookies still require HTTPS. Give MQTT a stable DNS name
   and TLS port, 62483 in the Debian setup. Test DNS, time, MQTT and device HTTPS from a relay network.
   [Debian UFW setup](install-debian.md#configure-ufw) · [nginx setup](install-debian.md#run-the-operator-ui-and-api-behind-nginx)
3. Put request size, concurrency, time and rate limits on public routes. New enrollment requests are closed by
   default and accepted for 15 minutes after the despot opens enrollment. This gates the application route only.
   The device listener and its authenticated backup and recovery routes keep running. Device credentials scope
   archive uploads and recovery requests to the authenticated relay.
   Reject oversized uploads before reading the whole body. Bind device credentials to their device scope and
   serve archive downloads and admin routes only on the operator listener.
   [REST service safeguards](https://cheatsheetseries.owasp.org/cheatsheets/REST_Security_Cheat_Sheet.html)
4. Build stock RMQTT 0.24.0 as in the runbook. Relays negotiate TLS 1.3 with it. The broker also accepts TLS
   1.2 ([D11](decisions.md#tls-versions-d11)). For each
   relay bind a unique account to the expected client ID and its direction-specific topic permissions. Disable
   anonymous access and plaintext public listeners. Politburo issues the account after HTTPS approval and
   serves the authorization callbacks on loopback. Test denial and revocation of active sessions. [Pilot topic matrix](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot)
5. Run both services with monitored restarts. Keep secrets and request bodies out of logs. Take a daily Turso
   snapshot on the VM using `VACUUM INTO`. Keep the revocation journal on the VM outside the database file and
   its snapshot directory. When the host team takes a VM snapshot, include its persistent state volumes.
   Retained broker content is a projection of the database.
   [Turso 0.8.4 compatibility](https://github.com/tursodatabase/turso/blob/v0.8.4/COMPAT.md)

RMQTT 0.24.0 skips publish ACL checks on Will messages from authenticated clients. The pilot accepts this
gap while it uses per-relay credentials. Revoke a lost or stolen relay immediately and check the broker
disconnect. Qualify 0.25.0 with a fresh run of the broker integration tests after the upstream fix ships.
[Upstream Will ACL fix](https://github.com/rmqtt/rmqtt/commit/2aef42cf43)

## Device HTTPS trust

The device endpoint uses a 20-year self-signed ECDSA P-256 leaf with a DNS or IP SAN matching the device URL.
During enrollment, the relay's mbedTLS verification callback captures the SHA-256 of the leaf DER as the
candidate pin. Hostname and validity checks still apply. The local relay page and the operator page display
the full fingerprint. Check the exact deployment certificate on the ESP32-S3 before commissioning.
[Certificate runbook](install-debian.md#create-the-device-https-certificate) ·
[Relay TLS trial](https://github.com/sjm42/hopaganda-relay/blob/acf408a457d7c50a027964b248d506689a86f56d71b36f9329d338c2b8d9f2a7/notes/firmware-design.md#tls-trial-results-2026-12-20)

Require TLS 1.3 and HTTP/1.1 on direct Politburo HTTPS listeners. Build Axum with the HTTP/1 feature, advertise
HTTP/1.1 in ALPN and run Hyper's HTTP/1 connection path. Keep early data and protocol upgrades off. Test TLS 1.3 acceptance and
TLS 1.2 refusal from a relay network. Update pilot relays locally before enrollment. Record handshake results
and memory headroom for both managed connections with the mbedTLS build while a BLE firmware transfer runs.
Check certificate validity dates and
require SNTP before opening either managed connection. NTP is available at the sites. Test a cold boot with NTP
unavailable and then restored, and verify that the local web UI and BLE check-in work while waiting.

The deployment uses a pinned self-signed device leaf, a private CA for MQTT and a separate browser-facing
certificate for nginx. Use a matching broker hostname and distribute its CA to Politburo and enrolled relays.
Replace device TLS
trust through deliberate local re-enrollment. Keep the existing pin on a mismatch and surface a diagnostic.
For commissioning over a public path, the despot can compare the full device certificate fingerprint on the two
GUIs. The six-digit code identifies the pending relay request. The fingerprint verifies the TLS server identity.

## Enrollment and backup commissioning

The operator starts with local infrastructure network access and the device HTTPS URL. The despot opens the
enrollment window. The relay submits its request and shows a six-digit confirmation code in its local GUI.
In another tab, the despot compares the displayed code and relay ID with the waitlist and clicks **OK** on the
matching row. The despot can import the relay's existing display names, Wi-Fi profiles and token hashes.
Politburo issues distinct device HTTPS and MQTT credentials to the approved pending session. The
relay tests both connections before committing managed mode. Display pairing stays physical, with central approval
of the association, given either by typing the display's code in Politburo or by approving a pending pairing. Put the exact steps and expected results in the paste-ready runbook, then verify them on a
disposable VM and bench relay.

The relay automatically uploads its backup after enrollment and restorable configuration changes. Verify that
capture is consistent, upload retries survive interrupted connections and a relay reboot, identical uploads do not
multiply archive copies, and a backup cannot be uploaded under another relay's ID. Restrict archive files to the
service and authorized host operators, and downloads to the despot interface. Keep a recovery copy available
independently of Politburo under ordinary infrastructure backup controls.

The private relay page lists backups and offers audited downloads for the despot. Configure
`backup_retention_days` in Politburo's TOML. It defaults to 30 days and always preserves the latest backup
for an active relay. `backup_quota_bytes` defaults to 16 MiB for each relay's archive history and for each bridge's
total uploads. When a new snapshot would exceed either limit, uploads return 429 until retention frees enough space.
Preserve the archive directory separately from Turso snapshots. Restore an archive through the relay's local admin UI.

## Local and host recovery

- **Failed relay.** Keep the original unit off the network; that is the operator's responsibility. Apply its
  latest archive on the replacement's local admin UI. The replacement is functionally identical: same identity,
  MQTT and HTTPS credentials, profiles and BLE bonds. Check network access and confirm the relay reconnects and
  adopts the current Politburo state.
  [Relay operator procedure](https://github.com/sjm42/hopaganda-relay/blob/master/docs/bring-up.md#operator-procedure)
- **Stolen relay.** Revoke and disconnect the old relay immediately. Enroll a fresh relay with new credentials,
  reassign the site/default and pair the displays again. Avoid reusing the stolen unit's identity and bonds.
- **Turso-only restore.** Follow the [database-only restore procedure](install-debian.md#database-only-restore). Keep the
  current VM-local journal. Replay its revocations with new device sessions and publishing fenced. Confirm
  approvals and retired topics before reopening device access. Time-based revisions put new publications above
  what relays accepted. Compare each relay's accepted marks on reconnect and fence any relay that is ahead.
- **Full VM restore.** Keep device traffic blocked and desired publishing paused before starting the restored
  VM. The restored journal can be as old as the restored database. The despot reviews the relays and reapplies
  any revocations since the snapshot before reopening access. Where the despot cannot establish whether a
  credential is still valid, leave it denied, verify the relay and issue fresh MQTT and HTTPS credentials.
  Invalidate restored operator sessions and pending enrollments. Then reconcile approvals and revisions as for
  a database-only restore. A revoked relay does not regain access during the review.
- **Compromise redeployment.** Rebuild the deployment with new server keys and relay credentials. Re-enroll relays
  deliberately against the replacement device listener. Rotate infrastructure credentials or repair BLE associations
  when the reachable relay archives or device keys were exposed. Keep the compromised deployment and its credentials
  out of the new trust chain. [Key compromise and recovery](https://cheatsheetseries.owasp.org/cheatsheets/Key_Management_Cheat_Sheet.html#key-compromise-and-recovery)
- **Operating manual.** Cover local setup and emergency network recovery, HTTPS enrollment with the trusted
  certificate, green-button check-ins, fleet status, backup receipt and local restore, certificate replacement,
  despot password reset and host recovery. Include named site variables, protected credential custody and exact
  commands after the service and broker release are selected.

## Firmware rollout

1. Pin a compatible relay and sign firmware pair. Rehearse the upgrade and recovery on one sign of each deployed
   compatibility level. Keep the previous pair and a relay archive accessible from the internal network.
2. If a protocol change would cut off the BLE update route, deliver an approved compatible build through the
   old relay first and verify a visit on the intended relay version on the bench. If neither release pair can
   bridge the change, book physical access before rolling out that site. Use the existing sign maintenance Wi-Fi
   or USB procedure when BLE is unavailable. The network team can reach the relay Wi-Fi and arrange physical
   access to the signs. Confirm the sign's maintenance reachability during the rehearsal.
3. Install the first managed-capable relay firmware through the relay's local web GUI before enrollment. After
   that, upload firmware to Politburo and assign it per relay: the relay image and the display package. Roll out to
   one relay first. Verify its TLS and sign check-ins, then the sign's reported firmware, adopted settings and a
   physically applied content revision. Roll back only to a
   known compatible pair that preserves managed restrictions, or take the unit out of managed service first.
   [Sign maintenance procedure](https://github.com/sjm42/hopaganda-display/blob/master/docs/bring-up.md)

## Commissioning checks

- From an off-site relay network verify MQTT TLS and device HTTPS. Confirm the operator GUI and archive downloads
  only appear on the operator listener. Check that closing enrollment rejects new requests while existing relays
  can upload backups. Exercise expired pending requests, repeat approvals, a changed HTTPS certificate, duplicate
  active IDs and invalid post-enrollment credentials.
- Verify that a blocked MQTT port and a blocked HTTPS port produce distinct diagnostics. Stop Politburo with the
  broker up and confirm new MQTT logins are refused, then stop the broker with HTTPS up. Existing signs keep
  working on cached policy and the green-button check-in. Local managed authoring remains disabled on station
  Wi-Fi and the recovery AP.
- Stop the broker, submit two updates, and rebuild an empty broker from the database. Confirm only the latest
  desired content and settings are republished, and relays republish their status on reconnect.
- Publish a Wi-Fi profile set the relay cannot use. Confirm it reverts to the last working set and reports it.
- Revoke a connected test relay through the despot confirmation. Verify that the reason is retained, an active
  MQTT session is kicked via loopback, and MQTT reconnection and device HTTPS calls are denied. Restore a
  Turso snapshot from before the revoke and confirm the VM-local journal still denies the old credentials.
  Rehearse a full VM restore with public device access closed until the despot completes the review.
- Confirm a settings update on a sleeping sign remains pending until adopted. Test a sign with older firmware
  and a prior local timing override. Restore a relay archive on a second board and confirm it reconnects with
  the archived credentials while the original stays off. An old status replay cannot make an observation look fresh.
