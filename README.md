# Hopaganda Politburo

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Central service for managing visitor information signs. The despot can enroll relays, approve and name displays,
edit policy, assign firmware, and revoke access. The content API versions typed content and renders reference
E1002 PNGs. Politburo queues updates during broker outages and rebuilds retained content, settings and display
lists when it reconnects.

The operator GUI uses the relay's Hopaganda branding and adapts to phone and desktop screens. The service embeds
its templates, stylesheet, logo and icon in the binary. Signed-in pages show Politburo's version and build under the
banner, and the start-up log records both. As for relay and display images, the build is the first 8 hex digits of
the binary's SHA-256: `sha256sum hopaganda-politburo | cut -c1-8` names the build a page should show.
Use **Content** to create and edit sign templates, preview a draft for the E1002 and then assign the saved item on a
relay's **Default content** panel.
The relay page shows delivery for content, settings and the approved display list, with observation times and any
settings or display-list refusals reported by the relay.
Open **Fleet** for relay presence, firmware, the default content and its delivery, and how many approved displays
show the latest content. Relays appear by their assigned hostname, like displays by their names, and list with named
relays first in hostname order, then the others by ID. Status older than three heartbeat intervals marks a relay
missing.
Status on Fleet, relay management, relay pages, sites and the content list stays current while the tab is visible.
Every ten seconds the page reads a change counter (`GET /api/v1/changes`), which moves on every database write and
every non-read request; the page refetches itself only when it moved, and once a minute for changes that come from
time passing, such as a relay turning missing. Open sections stay open, and a form you are editing is left alone until
it is saved or reset. No proxy setup beyond plain HTTP is needed.
Use **Sites** to create and rename fleet groups, then assign relays from the **Site** section on each relay page.
Fleet is the front page. It shows missing signs and relays with pending content or settings for each site, with
relays without a site last: **No site**, or **All relays** while no site exists. Relays that report their Wi-Fi
address link to their local web interface from Fleet, Relay management and the relay page. The same places show
where each relay connects from: the source address of its device HTTPS requests and, with `ipaddress = "%a"` in
RMQTT's login callback, of its broker connection. Behind NAT this is the site's public address.
A relay reached over LoRa shows the relay it is reached through, its bridge, and is offline with it. It is
[enrolled along with its bridge](docs/operator.md#remote-relays-over-lora). Its backups come over LoRa, and it fetches
its firmware during a visit, over a [Service Wi-Fi](docs/operator.md#firmware-for-a-remote-relay) such as a phone's hotspot.
Expand approved displays in **Fleet**, or open a relay, to see check-in, power, settings adoption and content evidence.
Check-in deadlines use the last confirmed settings and maximum jitter. After removing a sign over BLE, retire it on
the relay page to stop counting it as missing.
Firmware rollout shows the assigned and reported files by version and build and flags invalid packages or relay
rollback. Relay management lists uploads newest first with their build and use count; unused files can be deleted,
and a policy can follow the latest upload of each kind.
The relay page lists and downloads private backup archives. Retention defaults to 30 days and keeps the latest
archive for each active relay. Restore stays on the relay's local admin UI. [Backup operation](docs/service.md#relay-backup-archive)
Relay policy errors identify the affected field and keep the draft open for correction. Politburo queues configs
after they pass the shared relay validator.

The [Debian runbook](docs/install-debian.md) covers UFW, TLS, RMQTT callbacks and recovery. Default ports are
63749 for relay HTTPS, 62483 for MQTT TLS and 65317 for the private operator GUI and API. The operator listener
supports direct HTTPS or loopback HTTP behind nginx. [nginx setup](docs/install-debian.md#run-the-operator-ui-and-api-behind-nginx)
The [local bench runbook](docs/bench.md) runs Politburo and RMQTT from a checkout without a system install.
After dependencies are fetched, `cargo test --locked --offline` runs without a broker. The
[opt-in broker and fleet tests](docs/install-debian.md#optional-integration-tests) exercise RMQTT and Linux
simulators. Managed relay firmware and display enforcement are the next phase. [Implementation plan](docs/implementation-plan.md)

[Operating manual](docs/operator.md) covers commissioning, content, status, retirement and replacement.

| Guide | Purpose |
|---|---|
| [Implementation plan](docs/implementation-plan.md) | Pilot scope, implementation sequence and acceptance checks |
| [Decision record](docs/decisions.md) | Settled pilot decisions |
| [Debian install runbook](docs/install-debian.md) | Paste-ready TLS broker build, configuration, systemd and verification commands |
| [Service and API design](docs/service.md) | Content ownership, enrollment and offline reconciliation |
| [Debian and RMQTT deployment plan](docs/deployment.md) | Infrastructure, broker authorization and acceptance checks |
| [Shared enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md) | Device trust and local recovery |
| [MQTT mapping](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md) | Topics, QoS and delivery reports |
| [Security](https://github.com/sjm42/hopaganda-proto/blob/master/docs/security.md) | Backup, trust and experimental protection |

[Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
