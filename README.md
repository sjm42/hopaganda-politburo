# Hopaganda Politburo

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Optional central service for managing visitor information signs. An operator edits one guest network, previews it and assigns it to several signs. A later integration can rotate just the password through REST. The server tracks what each sign has actually displayed.

**Design stage.** The Rust service, web UI and provisioning endpoints are planned after standalone BLE operation. A [standalone relay](https://github.com/sjm42/hopaganda-relay) needs no Politburo installation.

| Guide | Purpose |
|---|---|
| [Service and API design](docs/service.md) | Content ownership, enrollment and offline reconciliation |
| [Debian and RMQTT deployment plan](docs/deployment.md) | Infrastructure, broker authorization and acceptance checks |
| [Shared enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md) | Device trust and local recovery |
| [MQTT mapping](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md) | Topics, QoS and delivery reports |
| [Security](https://github.com/sjm42/hopaganda-proto/blob/master/docs/security.md) | Backup, trust and experimental protection |

[Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
