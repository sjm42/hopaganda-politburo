# Hopaganda Politburo

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Optional central service for managing visitor information signs. Phase 1A implements the Linux write path.
The despot can sign in over HTTPS, create and version typed content, preview a reference E1002 PNG and assign
one default per relay. Politburo queues updates durably while the MQTT broker is down and rebuilds retained
content when it reconnects. A device HTTPS listener serves a health check.

The [Phase 1A runbook](docs/install-debian.md#phase-1a-linux) covers the stable Rust build, console setup,
static broker accounts and database snapshots. After dependencies are fetched, `cargo test --locked --offline`
runs without a broker or network access. Run the [optional broker and fleet tests](docs/install-debian.md#optional-integration-tests)
explicitly. The service and firmware advance independently through the managed [implementation plan](docs/implementation-plan.md).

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
