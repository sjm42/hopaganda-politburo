# Reference deployment on Debian

**Plan for managed operation.** RMQTT is a reference broker. The service and callbacks described here are planned. For standalone bench MQTT use manually configured credentials and equivalent topic permissions. Do not enable HTTP callbacks before the service exists.

## Network and installation

1. Place the service and broker on a private Debian VM reachable from the management network. Use separate service identities and persistent storage for database, broker state, certificates and backups. Keep HTTP authentication callbacks on loopback. Relays initiate outbound traffic.
2. Provide a resolvable permanent HTTPS enrollment URL, usually TCP 443, and an MQTT TLS listener, usually TCP 8883. Optionally provide local NTP on UDP 123, for example via chrony. Permit DNS as needed. Neither public Internet nor guest-to-management routing is required.
3. Install a tested [RMQTT release](https://github.com/rmqtt/rmqtt) or build the [rmqttd package](https://github.com/rmqtt/rmqtt/blob/master/rmqtt-bin/Cargo.toml) with `cargo install rmqttd`. Record the version and check `rmqttd --help`. Obtain the matching release's example configuration and plugin files separately if the binary installation does not include them. Check available plugins before selecting the integration.
4. Configure a TLS certificate and matching private key on the internal listener, disable anonymous access and disable plaintext external listeners. Provision the relay's broker trust independently of the HTTPS identity. Use dedicated accounts per relay plus a separate service account. Configure retention and verify resubscription behaviour against [the topic matrix](https://github.com/sjm42/hopaganda-proto/blob/master/docs/mqtt.md).
5. Run both services under the VM's supervisor with monitored restarts. Keep callback secrets and request bodies out of logs. Back up the database, broker configuration and authority identity securely. The authority must be able to reconstruct broker state.

## Optional automatic provisioning

After relay approval, issue unique credentials over the established enrollment channel. The broker can use the [RMQTT HTTP authentication plugin](https://github.com/rmqtt/rmqtt/blob/master/docs/en_US/auth-http.md). The following are proposed loopback bindings using the plugin's documented substitution fields.

| Setting | Example | POST parameters |
|---|---|---|
| `http_auth_req.url` | `http://127.0.0.1:9090/mqtt/auth` | clientid `%c`, username `%u`, password `%P` |
| `http_acl_req.url` | `http://127.0.0.1:9090/mqtt/acl` | access `%A`, username `%u`, clientid `%c`, topic `%t`, ipaddr `%a` |

Enable the plugin for authentication and authorization. Bind the account to the claimed client ID and approved assignments. Return an explicit 2xx `allow` or `deny` according to the installed plugin's contract. Never grant relay superuser access. Allow desired-state subscriptions only for assigned resources. Limit publishes to the relay's own availability, progress and telemetry routes. Block wildcards that escape scope. Check bridge permissions separately.

**Close the fallback path.** A non-2xx callback response can mean `ignore`, allowing later rules to decide. In `rmqtt-acl.toml` replace a terminal `["allow", "all"]` with `["deny", "all"]` and enable the plugin's denial-on-error behaviour. Confirm actual authentication-chain ordering. Disabling anonymous connections alone is insufficient. New connections may fail while the authority is down. Existing relays must keep serving cached content.

Manual broker configuration remains supported. A different broker can implement the same permissions without HTTP callbacks.

## Commissioning checks

- Confirm valid TLS and certificate pin behaviour. Refuse an incorrect server identity and an invalid account, even when the callback is offline or returns an error.
- Verify one relay can report and subscribe only within its scope. Try another relay's topic and a broad subscription using authorized test accounts. Revoke a test account and verify loss of access.
- Stop the broker, submit two updates, restart with empty retained storage and check that only the latest desired state reaches the display. Confirm last-will and subsequent online recovery.
- Rehearse database restore with test keys. Follow [key and revision recovery](https://github.com/sjm42/hopaganda-proto/blob/master/docs/security.md) before publishing. Do not restore an old encryption sequence under a live key.
