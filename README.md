# Hopaganda Politburo

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Optional central service for managing visitor information signs. An operator edits one guest network, previews it and assigns it to several signs. A later integration can rotate just the password through REST. The server tracks what each sign has actually displayed.

**Design stage.** Standalone BLE delivery is working on the bench. Managed relays enroll and upload backups over
HTTPS, and use a shared MQTT broker for content, settings and fleet reports. One despot account approves devices
and sees a site-grouped summary of missing devices, pending changes and firmware versions. Each relay has one
central default and one display policy. Managed relays serve cached state during outages.

| Guide | Purpose |
|---|---|
| [Implementation plan](docs/implementation-plan.md) | Pilot scope, implementation sequence and acceptance checks |
| [Decision record](docs/decisions.md) | Settled pilot decisions and the remaining open question |
| [Debian install runbook](docs/install-debian.md) | Paste-ready TLS broker build, configuration, systemd and verification commands |
| [Service and API design](docs/service.md) | Content ownership, enrollment and offline reconciliation |
| [Debian and RMQTT deployment plan](docs/deployment.md) | Infrastructure, broker authorization and acceptance checks |
| [Shared enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md) | Device trust and local recovery |
| [MQTT mapping](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md) | Topics, QoS and delivery reports |
| [Security](https://github.com/sjm42/hopaganda-proto/blob/master/docs/security.md) | Backup, trust and experimental protection |

[Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
