# Hopaganda Politburo

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Central service for many relays and their displays. The despot, its administrator, decides what the signs show and how
they behave from one web page. Start with the [project introduction](https://github.com/sjm42/hopaganda).

## Features

**Devices**
- **One approval** enrolls a relay with its displays and the remote relays behind it, after comparing a six-digit code.
- **Pair displays from the browser:** type the code from the sign, and it is paired, named and approved.
- **Remote relays over LoRa** are managed like any other, each with its own content, settings and displays. Their signal
  shows in both directions.
- **Revoke a lost relay** at once. The revocation survives a database restore.

**Content and settings**
- **Content library** with versions and previews drawn by the same renderer as on the relays. Each relay gets one
  default for all its displays.
- **Central settings** for relays and displays, checked before they are sent. Relays keep them during an outage.
- **Safe Wi-Fi changes:** a relay that does not reach Politburo within 10 minutes goes back to its last working
  networks.

**Overview and care**
- **Fleet page by site:** who is online, what is delivered, firmware, battery and missing signs. It updates itself.
- **Real delivery status:** what is on each panel, not just what was sent.
- **Firmware rollout:** assign a version or follow the latest. A bridge is updated before its remote relays, which fetch
  theirs over a **Service Wi-Fi**, such as a phone's hotspot.
- **Automatic relay backups,** kept for 30 days by default, to restore onto the relay or its replacement.

**Running it**
- **One binary** with an embedded database, on Debian next to the RMQTT broker.
- **TLS 1.3** for relays with a pinned certificate. Every relay has its own credentials and sees only its own topics.
- **Works in phone and desktop browsers.** The operator page is private and can run behind nginx.

## How it works

```mermaid
flowchart LR
    despot(["Despot's browser"]) --> pb["Politburo"]
    pb <--> broker[("MQTT broker")]
    broker <-- "content, settings, status" --> relay["Relay"]
    relay -- "HTTPS: enrollment, firmware, backups" --> pb
    relay -- "BLE" --> d1["Displays"]
    relay -. "LoRa" .-> remote["Remote relay"]
    remote -- "BLE" --> d2["Displays"]
```

[Flows, step by step](docs/flows.md) has diagrams of enrollment, display pairing, LoRa pairing, content, firmware
updates, backups and outages. The [operating manual](docs/operator.md) covers daily use and [what the pages
show](docs/operator.md#what-the-pages-show).

## Running it

The [Debian runbook](docs/install-debian.md) covers UFW, TLS, RMQTT callbacks and recovery. Default ports are 63749 for
relay HTTPS, 62483 for MQTT TLS and 65317 for the private operator GUI and API. The operator listener supports direct
HTTPS or loopback HTTP behind nginx. [nginx setup](docs/install-debian.md#run-the-operator-ui-and-api-behind-nginx) The
[local bench runbook](docs/bench.md) runs Politburo and RMQTT from a checkout without a system install. After
dependencies are fetched, `cargo test --locked --offline` runs without a broker. The [opt-in broker and fleet
tests](docs/install-debian.md#optional-integration-tests) exercise RMQTT and Linux simulators.

The start-up log and the signed-in pages show version and build. The build is the first 8 hex digits of the binary's
SHA-256: `sha256sum hopaganda-politburo | cut -c1-8` names the build a page should show.

| Guide | Purpose |
|---|---|
| [Flows, step by step](docs/flows.md) | Diagrams of pairing, enrollment, LoRa, content, firmware and backups |
| [Operating manual](docs/operator.md) | Commissioning, content, status, firmware, retirement and replacement |
| [Implementation plan](docs/implementation-plan.md) | Pilot scope, implementation sequence and acceptance checks |
| [Decision record](docs/decisions.md) | Settled pilot decisions |
| [Debian install runbook](docs/install-debian.md) | Paste-ready TLS broker build, configuration, systemd and verification commands |
| [Service and API design](docs/service.md) | Content ownership, enrollment and offline reconciliation |
| [Debian and RMQTT deployment plan](docs/deployment.md) | Infrastructure, broker authorization and acceptance checks |
| [Shared enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md) | Device trust and local recovery |
| [MQTT mapping](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md) | Topics, QoS and delivery reports |
| [Security](https://github.com/sjm42/hopaganda-proto/blob/master/docs/security.md) | Backup, trust and experimental protection |

[Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
