# Changelog

## 2.4.0 (2026-12-25)

- Display approvals follow the current BLE bond. A replacement bond withdraws the previous approval and requires
  a fresh decision. Update Politburo before the relays.
- Each bridge can hold eight unrevoked remote relay enrollments, including relays it no longer lists. **Revoke
  access** frees a slot. Restoring a revoked identity requires direct enrollment and fresh operator approval.
- Backup history has a configurable 16 MiB quota per relay. The same quota applies to each bridge's total uploads.
  A rejected upload leaves the latest stored backup available.

## 2.3.0 (2026-12-23)

- Fleet and the relay's page show the LoRa signal of a remote relay in both directions, in dBm and SNR: how its bridge
  hears it and how it hears the bridge. The second one needs newer firmware on the bridge. Update Politburo first:
  earlier versions refuse the reports of such a bridge.

## 2.2.0 (2026-12-23)

- Fleet and the relay's page say since when a display runs on battery and when its battery was last full, such as **On
  battery for 23 days** with both dates. Needs display and relay firmware 2.2.0. Update Politburo first: earlier
  versions refuse the reports of such displays.

## 2.1.0 (2026-12-23)

- **Approving a relay accepts its displays too**, under the names they have, and the relays behind it over LoRa with
  theirs. The form lists them all. Untick **Accept these displays** to decide on each later. Displays that were rejected
  or removed there before, or belong to another relay, still wait for approval, and so do those paired later on the
  relay's own page. Remote relays appear on the form with relay firmware 2.1.0 on the bridge.
- A relay on Wi-Fi networks set on its own page (**Local override**, relay firmware 2.1.0), or back on earlier ones
  because the new did not work, says so on its page. Saving its settings there sends them again, even unchanged. Before,
  that did nothing.

## 2.0.0 (2026-12-23)

Relays and displays with earlier firmware go on working. Update Politburo before them.

- The firmware rollout says when a relay must be flashed over USB before it can hold display firmware.
- Display packages may be up to 5 MiB less 4 KiB and relay images up to 5 MiB, as in the relay's new flash layout.
- Remote relays: a relay without a network, paired over LoRa with an enrolled one, is enrolled without further approval
  and shown in Fleet as **Over LoRa through** that relay, its bridge. It has its own content, settings, displays and
  pairing windows, starts with its local settings and, where it has none, the bridge's site and content. Its Wi-Fi
  is set on the relay itself. Its backups come over LoRa. It is offline with its bridge. Revoke it on its
  page to remove it; it comes back only after both relays are paired anew. Needs relay firmware with remote relays on both ends.
- **Service Wi-Fi** for the firmware of remote relays, which is too large for LoRa. Set the name and password of a
  network you bring along, such as your phone's hotspot on 2.4 GHz, under **Relay management**, or another one on a
  relay's page. Assign firmware as for any relay: Fleet says **Firmware waiting for a visit** until the relay finds that
  network and fetches it. Its displays learn the network too.
- A remote relay's image waits until its bridge runs the same or a later version, because an older bridge may not
  understand it.
- Display packages for the E1002 are for the E1001 too.
- Migration 010 adds the bridge to the relay table, 011 the Service Wi-Fi.

## 1.9.0 (2026-12-23)

- A relay without a time zone of its own now gets the server's instead of UTC, from `TZ` or `/etc/localtime`. The relay
  page names it. At its start Politburo sends relays left blank a new config if that zone is another than they have, so
  their displays change to local time after this update. Type `UTC` for a relay that is to stay on UTC. Restart
  Politburo after changing the server's zone.
- Pages show times in the server's zone with the offset, such as `14:05:09 UTC+2`, and UTC on hovering.
- Fixed the time zone field in Firefox: typing a city such as `Helsinki` now suggests its zone.
- Fleet, Relay management and the relay page show where each relay connects from, beside its local web interface
  link: the source address of its device HTTPS requests and of its broker login, both direct connections, so behind
  NAT the site's public address. When the two differ, both are shown by channel. Politburo stores each address when
  it changes (migration 009). The broker address needs `ipaddress = "%a"` in RMQTT's `http_auth_req.params`; the
  Debian runbook and bench guide include it, and Politburo accepts logins without it.
- Dependency updates, among them `base64` 0.23.

## 1.8.1 (2026-12-21)

- Display status shows the running firmware and the assigned package side by side as version and build, instead of
  "Matches assigned package" or "Different version". The comparison went by version only, so another build of the
  same version read as a match. A note now explains the cases versions do not: a package for another model, and
  another build of the running version, which relays never offer.

## 1.8.0 (2026-12-21)

- The relay policy's time zone field lists all 488 tz database zones by name, from the shared protocol table that
  the relay's page uses too, served compressed as `/assets/zones.js`. A zone typed or picked by name, such as
  `Europe/Helsinki`, `europe/berlin` or `Tallinn`, is saved as its POSIX rule, and the hint under the field names the
  cities that share the saved rule. Abbreviations such as `EET` are not zones; the error now says what is accepted.
- The relay policy editor shows saved Wi-Fi passwords instead of blanking them. Admin tokens stay hidden; only their
  hashes are stored. An empty password still keeps the saved one for the same SSID and username, so a page opened
  before the upgrade cannot wipe them, and open networks remain unsupported: a new profile without a password is
  refused.

## 1.7.1 (2026-12-21)

- Fleet and Relay management list relays with an assigned hostname first, in hostname order regardless of case,
  then the others by relay ID. They were in relay ID order.

## 1.7.0 (2026-12-21)

- Signed-in pages show Politburo's version and build under the banner; on narrow screens the line moves below the
  logo. The build is the first 8 hex digits of the executable's SHA-256, as for relay and display images. The
  start-up log records the build beside the version.

## 1.6.1 (2026-12-21)

- A "Politburo" banner in the page header, between the wordmark and **Sign out**, in the wordmark's condensed
  capitals over its red rule. Narrow screens leave it out.

## 1.6.0 (2026-12-21)

- Name relays by their assigned hostname, as displays by their names: `hostname · relay ID` on Fleet, relay
  management and the relay page.
- Fleet shows each relay's default content by name and version above its delivery states, and how many approved
  displays show the latest content. A display counts only when its relay has taken the latest content and the panel
  applied it.
- The display status names the default content beside the relay's revision and explains that each relay has its own
  revision numbers for the same content.

## 1.5.0 (2026-12-21)

- Dependency updates: `embuild` 0.33.8 through the relay crate, which drops `filetime`.

## 1.4.0 (2026-12-21)

- Pair displays from Politburo. On a relay's page, **Pair a display** takes the six-digit code the display shows
  and a name. Politburo sends the code to the relay in a one-time `relay/R/command` message, never retained, and the
  relay opens its ordinary pairing window. The display that pairs is approved at once under that name, so pairing
  and approval happen in one place. The page follows the window (open, failed, paired, approved, closed, expired,
  cancelled or refused) and offers **Cancel pairing**. The code is never stored or logged: migration 008 keeps only
  a request row. The relay's local pairing and approval under **Pending** still work.
- The form appears for relays whose status lists the `remote-pairing` feature (relay firmware 1.5.0), while the relay
  is online and Politburo is connected to the broker; otherwise the page says why.
- The broker ACL callback lets Politburo publish `relay/R/command` and subscribe to `command/reported`, and each relay
  subscribe to its own `command` and publish its own `command/reported`. Brokers that ask Politburo's callback, as
  in the installation and bench guides, need no change.
- Relay firmware 1.5.0 also works with older Politburo, without pairing from Politburo: the broker refuses its
  command subscription, and the relay then sends none of the new fields. Update Politburo to use the feature.

## 1.3.0 (2026-12-21)

- Render operator pages with Askama instead of Tera. Templates compile into the binary, so a template syntax error,
  an unknown field or a type mismatch fails the build instead of startup or a page view. Each page is a typed struct
  in `src/pages.rs`. The pages render the same HTML as before; Tera, its runtime template parsing and the gzipped
  template copies are gone.

## 1.2.2 (2026-12-21)

- Let browsers cache the stylesheet, scripts, logo and favicon. Pages link them with a content version
  (`/assets/live.js?v=…`) and they are served as immutable for a year, so a page load no longer refetches them and
  a new build still takes effect at once. Pages stay `no-store`.
- Serve the scripts, stylesheet and favicon gzipped, compressed once at build time as in the relay and display
  firmware (`build.rs`, `flate2` as a build dependency). Only the gzip copies are compiled in; a client that does
  not accept gzip gets the file unpacked for that response. About 28 KB becomes 9 KB; nginx passes gzipped
  responses through unchanged. The page templates are compiled in gzipped too and unpacked once at startup.

## 1.2.1 (2026-12-21)

- Relay management lists each relay's running firmware and build from its latest status. Until a relay reports, it
  shows the version from enrollment, marked as such.
- Open pages poll the change counter every ten seconds instead of five. The nginx example keeps those polls out of
  the access log.

## 1.2.0 (2026-12-21)

- List firmware newest upload first with upload time, build and the number of relay policies using each file.
  Delete unused files. Migration 7 adds the build and the policy flags; builds of earlier uploads are read once from
  the stored files.
- Let a relay policy follow **Latest** for its relay image and display package: the highest version, the newest
  upload among equal versions. New uploads roll out to following relays.
- Show the assigned and reported firmware by version and build with a shortened file digest.
- Keep status current without reloading: every five seconds while the tab is visible, pages read a change counter
  (`GET /api/v1/changes`, moved by every database write and non-read request) and refetch themselves only when it
  moved, or once a minute. Only what changed is updated, keeping open sections, scroll position and forms being
  edited. A notice tells when Politburo is unreachable or the session has ended.

## 1.1.0 (2026-12-21)

- Send signed-out page requests, such as a reload after a restart, to the sign-in page, and return to the page
  after signing in. Failed sign-ins show a message instead of a JSON error. The API still answers 401.
- Make Fleet the front page and remove Overview. `/` and sign-in lead to Fleet.
- Narrow the Fleet columns: status times show the date and the time to the second on separate lines, and delivery
  states stay on one line.
- Name the Fleet group of relays without a site **No site**, or **All relays** while no site exists.
- Link each relay's Wi-Fi address from its status to its local web interface in Fleet, Relay management and on the
  relay page. Relays sending the address need this version first.
- Log the version at startup. The default log filter now shows Politburo's own info events, and `RUST_LOG`
  replaces it instead of being capped at warnings. Colour codes appear only on a terminal, not in the journal.

## 1.0.1 (2026-12-21)

- Save content behind a compressing proxy. nginx with gzip weakens the ETag, and the editor now sends it back
  strong, so saves no longer fail with "Someone saved a newer version".

## 1.0.0 (2026-12-21)

- Give Fleet details the full table width and show the content preview at up to 800 px with smooth scaling.
- Show the relay enrollment URL in Relay management, using a certificate name or configured enrollment host.

- Support a loopback HTTP operator listener behind nginx. Browser session cookies remain Secure.
- Show approved display check-in times in UTC with their age on the relay and fleet pages.

- Default to device HTTPS on 63749, MQTT TLS on 62483 and operator HTTPS on 65317. Explicit configuration
  still takes precedence. Document the UFW rules and the cutover for enrolled relays.

- Document Debian UFW rules for relay traffic, private operator access and loopback broker control, including
  how to add the relay rules to an active firewall.

- Let the despot manage sites and relay assignments with an audit trail. Group Fleet by site and count missing signs
  and relays with pending content or settings.

- Use the protocol crate for relay time-zone and Wi-Fi validation and for completing BLE settings.

- Add an operating manual and a database-only restore procedure. Document the pilot broker Will ACL gap.

- Mark approved displays retired after BLE removal, preserving their observations and auditing the action.
- Flag overdue display check-ins using the last fingerprint-confirmed cadence and its maximum jitter.

- Accept dotted and underscored relay hostnames and display names, with a firmware compatibility warning.
- Check relay Wi-Fi, POSIX time zones and completed BLE display settings before publication.
- Compare firmware assignments and reported digests on Fleet and relay pages, and show display version matches.
- Keep backup history with configurable retention and add despot-only downloads with an audit entry per export.

- Add a fleet overview with relay mode, presence, firmware, delivery, display counts and missing status.
- Show approved display check-in, power, settings adoption and current content evidence in Fleet and on relay pages.
- Report relay policy validation errors by field before queuing MQTT updates.

- Add a content library and editor with draft E1002 previews, plus default content assignment on each relay page.
- Show broker publication, relay acceptance and reported refusals for each delivery stream. Separate pending and
  approved display pairings and label retained availability as prior evidence.
- Document a disposable checkout-based bench with stock RMQTT and add stdin password input for despot bootstrap.

- Implemented the Phase 1A Linux service with TLS 1.3 operator and device listeners, despot login and a cookie-authenticated content API.
- Added embedded Turso migrations, a durable MQTT outbox, broker reconnect reconciliation and atomic database snapshots.
- Added reference E1002 PNG previews and portable relay simulations with fictional display fixtures.
- Added an opt-in RMQTT TLS integration test for static ACLs, delivery and retained rebuild after broker restart.
- Updated Argon2 to 0.6.0 and Tera to 2.4.0, and refreshed the lockfile. Existing despot password hashes remain usable.

- Added the managed device HTTPS API for enrollment, display pairings, backups, firmware downloads and revision checks.
- Added relay management pages, independent retained settings and display streams, and observed delivery status.
- Added RMQTT authentication and ACL callbacks, durable revocation and verified disconnect retries.
- Validate the device HTTPS leaf at startup and document the relay-compatible ECDSA P-256 certificate.
- Style the operator GUI with the relay's Hopaganda branding, responsive layouts and clearer management forms.

No software release yet. This repository versions independently of the wire protocol.
