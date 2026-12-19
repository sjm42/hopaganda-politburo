# Reference deployment on Debian

**Plan for managed operation.** The pilot uses a dedicated broker and manually provisioned relay accounts with
direction-specific topic permissions. RMQTT is a reference candidate. Select and test a release before deployment.
Automated HTTPS enrollment and broker callbacks follow the pilot. [Implementation plan](implementation-plan.md)

## Network and installation

1. Place the service and broker on a private Debian VM reachable from the management network. Use separate service identities and persistent storage for database, broker state, certificates and backups. Relays initiate outbound traffic. Serve the operator UI and API over verified HTTPS.
2. Provide a resolvable HTTPS service URL, usually TCP 443, and an MQTT TLS listener, usually TCP 8883. Reserve the permanent enrollment URL for automated provisioning. Optionally provide local NTP on UDP 123, for example via chrony. Permit DNS as needed. Neither public Internet nor guest-to-management routing is required.
3. Install a tested [RMQTT release](https://github.com/rmqtt/rmqtt) or build the [rmqttd package](https://github.com/rmqtt/rmqtt/blob/master/rmqtt-bin/Cargo.toml) with `cargo install rmqttd`. Record the version and check `rmqttd --help`. Obtain the matching release's example configuration and plugin files separately if the binary installation does not include them. Check available plugins before selecting the integration.
4. Configure a TLS certificate and matching private key on the internal listener, disable anonymous access and disable plaintext external listeners. Provision relay broker trust independently of the HTTPS identity. Bind each relay account to its client ID and own relay routes. Use a separate service account, a dedicated managed topic root and default-deny rules. Include retained state and resubscription in commissioning. [Pilot topic matrix](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md#managed-pilot)
5. Run both services under the VM's supervisor with monitored restarts. Keep request bodies and credentials out of logs. Protect the database, broker configuration, authority identity and backups as secret-bearing data. Take a consistent SQLite snapshot through the backup API or by stopping the service for backup. Retained broker content is a projection of the database. [SQLite backup API](https://sqlite.org/backup.html)

## Manual commissioning runbook deliverable

Ship paste-ready commands against the chosen Debian and broker releases. The operator supplies the server name,
certificate path, relay ID, broker account and initial default. The runbook must cover installing services,
provisioning one scoped client ID, setting relay trust and commissioning through the local admin UI, pairing signs,
checking a displayed test change, and undoing the pilot configuration. Use example IDs and placeholders for secrets.
Verify the commands from a disposable VM and a bench relay, and record the expected output for each step.

## Optional automatic provisioning

After HTTPS enrollment is implemented, issue unique credentials to an approved relay over the established enrollment channel. Bind broker callbacks to loopback and protect the callback endpoint. The broker can use the [RMQTT HTTP authentication plugin](https://github.com/rmqtt/rmqtt/blob/master/docs/en_US/auth-http.md). The following are proposed loopback bindings using the plugin's documented substitution fields.

| Setting | Example | POST parameters |
|---|---|---|
| `http_auth_req.url` | `http://127.0.0.1:9090/mqtt/auth` | clientid `%c`, username `%u`, password `%P` |
| `http_acl_req.url` | `http://127.0.0.1:9090/mqtt/acl` | access `%A`, username `%u`, clientid `%c`, topic `%t`, ipaddr `%a` |

Enable the plugin for authentication and authorization. Bind the account to the claimed client ID and approved assignments. Return an explicit 2xx `allow` or `deny` according to the installed plugin's contract. Never grant relay superuser access. Allow desired-state subscriptions only for assigned resources. Limit publishes to the relay's own availability, progress and telemetry routes. Block wildcards that escape scope. Check bridge permissions separately.

**Close the fallback path.** A non-2xx callback response can mean `ignore`, allowing later rules to decide. In `rmqtt-acl.toml` replace a terminal `["allow", "all"]` with `["deny", "all"]` and enable the plugin's denial-on-error behaviour. Confirm actual authentication-chain ordering. Disabling anonymous connections alone is insufficient. New connections may fail while the authority is down. Existing relays must keep serving cached content.

Manual broker configuration remains supported. A different broker can implement the same permissions without HTTP callbacks.

## Commissioning checks

- Confirm valid TLS and certificate pin behaviour. Refuse an incorrect server identity and an invalid account, even when the callback is offline or returns an error.
- Verify each relay can report and subscribe only within its approved scope. Test denied cross-relay and wildcard routes with test accounts. On revocation end active access as well as future logins. Record how the selected broker applies ACL and credential changes to connected clients.
- Stop the broker, submit two updates, restart with empty retained storage and check that only the latest desired state reaches the display. Confirm last-will and subsequent online recovery.
- Stop Politburo with the broker still up. Save a local default with the relay admin token, then restart Politburo
  and verify that the same central revision takes effect again. Confirm the override and handback appear in relay
  status and on the panel at subsequent check-ins.
- Rehearse an older database backup with test data. Pause desired publishing and successful sync replies. Confirm
  active relay credentials, retired topics and each relay's accepted central revision floor before resuming.
  Leave unreachable relays fenced until reconciled. A current database can rebuild lost broker retention directly.
  [Backup and recovery boundaries](https://github.com/sjm42/hopaganda-proto/blob/master/docs/security.md)
