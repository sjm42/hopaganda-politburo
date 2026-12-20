# Install on Debian

This runbook targets a clean Debian 13 VM with systemd and a sudo-capable build account. The broker steps build stock RMQTT 0.24.0
with a TLS-only listener. Use a broker DNS name and a PEM certificate chain and key issued for it. Relays receive that
broker trust through enrollment. The device HTTPS certificate and the operator HTTPS certificate are separate
deployment inputs.

## Phase 1A Linux

Build from the Politburo checkout with `hopaganda-proto`, `hopaganda-render` and `hopaganda-relay` checked out
beside it. Use stable Rust, a C compiler, CMake, Clang and libclang. The dependency list under the broker build
also covers these build tools. Keep the Cargo lockfile for reproducible registry dependency versions.

```bash
cargo build --release --locked
cargo test --locked --offline
```

Install the binary and a copy of [the example configuration](../politburo.example.toml). Use the installation
and systemd commands below, with `target/release/hopaganda-politburo` as the binary and the edited copy as the
configuration. Provide separate operator and device certificate/key paths, with private key access restricted
to the service account. Keep the operator address private unless it needs wider exposure.
Set the MQTT host to the DNS name in its certificate, install the trusted broker CA and put the Politburo account
password in the configured password file, readable only by the service account and host administrators.
The service verifies the broker over TLS 1.3 and keeps accepting operator edits during broker outages.

With the service stopped and its state directory owned by the service account, initialize the despot password
and register each relay ID. Use the actual relay ID in place of the fictional example:

```bash
sudo -u politburo /usr/local/bin/hopaganda-politburo admin bootstrap
sudo -u politburo /usr/local/bin/hopaganda-politburo admin add-relay 001122334455
```

Use `admin reset-password` with the service stopped to replace a bootstrapped password. The new server process
accepts the replacement password and requires every operator to sign in again. The operator browser starts at
`/login`; each operator API route uses that listener. The device port exposes `GET /health`.

For Phase 1A, use the RMQTT TLS listener and RAM retainer described below with static accounts. In
`rmqtt.toml`, set `plugins.default_startups = ["rmqtt-retainer"]`; keep the built-in ACL enabled. Skip the
callback and management token setup. Limit the ACL file to the broker account and host administrators.
Use separate strong passwords and client IDs. The following entries show one fictional relay. Add one
CONNECT, subscribe and publish rule per relay before the final deny:

```toml
disconnect_if_pub_rejected = true
rules = [
  ["allow", { user = "politburo", clientid = "politburo", protocol = 4, password = "replace-fictional-central-password" }, "connect"],
  ["allow", { user = "politburo", clientid = "politburo" }, "publish", ["hopaganda/v1/relay/+/set"]],
  ["allow", { user = "politburo", clientid = "politburo" }, "subscribe", [{ eq = "hopaganda/v1/relay/+/reported" }]],
  ["allow", { user = "relay-001122334455", clientid = "hopaganda-001122334455", protocol = 4, password = "replace-fictional-relay-password" }, "connect"],
  ["allow", { user = "relay-001122334455", clientid = "hopaganda-001122334455" }, "subscribe", [{ eq = "hopaganda/v1/relay/001122334455/set" }]],
  ["allow", { user = "relay-001122334455", clientid = "hopaganda-001122334455" }, "publish", [{ eq = "hopaganda/v1/relay/001122334455/reported" }]],
  ["deny", "all"]
]
```

Delivery is covered in the [service API](service.md#phase-1a-api). The portable simulator can process central
content and serve simulated BLE displays. It currently reports relay-local revisions from the standalone
core. Managed relay firmware must report the central revision for Politburo to record acceptance.

### Optional integration tests

With RMQTT 0.24.0 available as `rmqttd` on PATH, run the broker test and the fleet simulation explicitly:

```bash
cargo test --locked --offline rmqtt_tls_delivery_and_restart -- --ignored
cargo test --locked --offline tests::fleet_load -- --ignored
```

Set `RMQTTD` to an absolute binary path to select another installation. The broker test starts and stops its
own loopback listener with a temporary certificate, fictional accounts and RAM-only retained state. It checks
retained QoS 1 delivery, rejected credentials and cross-relay subscription, report ingestion and recovery after
broker restarts. The fleet simulation uses the real portable relay core for 20 relays and 100 BLE display clients
without a broker. The broker test supplies a separate managed-format acceptance fixture.

### Database snapshots

The running service takes one snapshot per UTC day under `state_dir/snapshots`. The filename uses the UTC Unix
day number. Keep copies according to the host's backup policy. To take a named snapshot, stop the service
and run the console command as the service account:

```bash
sudo -u politburo /usr/local/bin/hopaganda-politburo snapshot /var/lib/politburo/manual-snapshot.db
```

Choose a new path in an existing directory writable by the service account. The command stages `VACUUM INTO`
in that directory and publishes the completed file without replacing an earlier copy. A leading
`.politburo-incomplete-` directory is private staging and can be removed after the process has stopped.
The destination directory must have a UTF-8 path without single quotes.

To rehearse a restore, copy a completed snapshot as `politburo.db` into a fresh private state directory
without WAL or other sidecar files. Use a disposable configuration with that state directory, isolated TLS
ports and a separate broker and client ID. Verify object edits and retained republishing. Keep the original
database and its associated files together if moving them aside for recovery. See the [deployment
plan](deployment.md#local-and-host-recovery) for recovery steps when later pilot features are in use.

## Install RMQTT 0.24.0

Install prerequisites. `mosquitto-clients` provides test clients. Build as an unprivileged user with a current
stable Rust toolchain from rustup.

```bash
sudo apt-get update
sudo apt-get install -y ca-certificates curl git build-essential cmake clang libclang-dev iproute2 adduser \
  pkg-config libssl-dev libz-dev protobuf-compiler python3 perl openssl mosquitto-clients
if ! command -v rustup >/dev/null 2>&1; then
  rustup_installer="$(mktemp)"
  curl -fsSL https://sh.rustup.rs -o "$rustup_installer" &&
    sh "$rustup_installer" -y --profile minimal &&
    . "$HOME/.cargo/env"
fi
rustup toolchain install stable --profile minimal
rustc +stable --version
```

The broker is built unmodified. Its server builder calls rustls's `with_safe_default_protocol_versions()`, which
enables TLS 1.3 and TLS 1.2, and a client that offers TLS 1.3 gets TLS 1.3. Relays offer it, so managed MQTT runs
over TLS 1.3. TLS 1.2 stays available on the broker, with rustls's forward-secret AEAD suites only
([D11](decisions.md#tls-versions-d11)). On Linux RMQTT uses rustls's AWS-LC provider, so the build needs a C
toolchain and CMake.
[RMQTT release](https://github.com/rmqtt/rmqtt/releases/tag/0.24.0) · [Tagged TLS configuration](https://github.com/rmqtt/rmqtt/blob/0.24.0/rmqtt-net/src/builder.rs)

```bash
(
  set -eu
  work="$(mktemp -d)"
  git clone --depth 1 --branch 0.24.0 https://github.com/rmqtt/rmqtt.git "$work/rmqtt"
  cd "$work/rmqtt"
  test "$(git rev-parse HEAD)" = 7a8fd788701ffbee2afd2cd5a02c793f6e7b0f68
  cargo +stable build --release --locked -p rmqttd
  sudo install -m 0755 target/release/rmqttd /usr/local/bin/rmqttd
  /usr/local/bin/rmqttd --version
)
```

Expected version begins with `rmqtt/0.24.0`. [Rust installation](https://rust-lang.org/tools/install/)

## Configure the broker

Use the static ACL above in Phase 1A. The callback and management API setup below is for Phase 1B.

Set the two input paths, then run the block. The certificate chain begins with the server certificate. The private
key must be usable by an unattended service. Keep the trust certificate handed to relays separate from these files.

```bash
BROKER_CERT=/path/to/broker-fullchain.pem
BROKER_KEY=/path/to/broker-key.pem
(
  set -eu
  test -r "$BROKER_CERT"
  test -r "$BROKER_KEY"
  getent passwd rmqttd >/dev/null || sudo adduser --system --group --no-create-home rmqttd
  getent passwd politburo >/dev/null || sudo adduser --system --group --no-create-home politburo
  sudo install -d -o root -g rmqttd -m 0750 /etc/rmqtt /etc/rmqtt/plugins /etc/rmqtt/tls
  sudo install -d -o root -g politburo -m 0750 /etc/politburo
  sudo install -o root -g rmqttd -m 0640 "$BROKER_CERT" /etc/rmqtt/tls/fullchain.pem
  sudo install -o root -g rmqttd -m 0640 "$BROKER_KEY" /etc/rmqtt/tls/key.pem
)
```

Install these settings on a fresh VM. The only MQTT listener is TLS on TCP 8883, bound to IPv4. RMQTT's internal
RPC and authenticated client-disconnect API are bound to loopback. Retained state lives in RAM and Politburo
rebuilds it from Turso after broker restart.

```bash
sudo install -o root -g rmqttd -m 0640 /dev/stdin /etc/rmqtt/rmqtt.toml <<'TOML'
node.id = 1
rpc.server_addr = "127.0.0.1:5363"
log.to = "console"
log.level = "warn"

plugins.dir = "/etc/rmqtt/plugins"
plugins.default_startups = ["rmqtt-retainer", "rmqtt-auth-http", "rmqtt-http-api"]
plugins.disabled_default_startups = ["rmqtt-shared-subscription"]
mqtt.max_sessions = 256

[listener.tls.devices]
addr = "0.0.0.0:8883"
cert = "/etc/rmqtt/tls/fullchain.pem"
key = "/etc/rmqtt/tls/key.pem"
cross_certificate = false
allow_anonymous = false
max_connections = 256
max_handshaking_limit = 32
handshake_timeout = "10s"
max_packet_size = "32KB"
message_expiry_interval = "0s"
TOML

sudo install -o root -g rmqttd -m 0640 /dev/stdin /etc/rmqtt/plugins/rmqtt-retainer.toml <<'TOML'
storage.type = "ram"
max_retained_messages = 2048
max_payload_size = "16KB"
retained_message_ttl = "0s"
TOML

sudo install -o root -g rmqttd -m 0640 /dev/stdin /etc/rmqtt/plugins/rmqtt-acl.toml <<'TOML'
disconnect_if_pub_rejected = true
rules = [["deny", "all"]]
TOML

sudo install -o root -g rmqttd -m 0640 /dev/stdin /etc/rmqtt/plugins/rmqtt-auth-http.toml <<'TOML'
http_timeout = "3s"
deny_if_error = true
disconnect_if_pub_rejected = true

http_auth_req.url = "http://127.0.0.1:9090/mqtt/auth"
http_auth_req.method = "post"
http_auth_req.headers = { content-type = "application/x-www-form-urlencoded" }
http_auth_req.params = { clientid = "%c", username = "%u", password = "%P", protocol = "%r" }

http_acl_req.url = "http://127.0.0.1:9090/mqtt/acl"
http_acl_req.method = "post"
http_acl_req.headers = { content-type = "application/x-www-form-urlencoded" }
http_acl_req.params = { access = "%A", username = "%u", clientid = "%c", topic = "%t" }
TOML
```

Provision the same broker management token in the service's token file and in RMQTT's loopback API configuration.
The block reuses an existing token. Run it before starting the broker.

```bash
(
  set -eu
  if sudo test -e /etc/politburo/rmqtt-admin.token; then
    token="$(sudo cat /etc/politburo/rmqtt-admin.token)"
  else
    token="$(openssl rand -hex 32)"
    printf '%s\n' "$token" |
      sudo install -o root -g politburo -m 0640 /dev/stdin /etc/politburo/rmqtt-admin.token
  fi
  test "${#token}" -eq 64
  case "$token" in *[!0-9a-f]*) exit 1 ;; esac
  {
    printf '%s\n' 'http_laddr = "127.0.0.1:6060"' 'http_request_log = false'
    printf 'http_bearer_token = "%s"\n' "$token"
  } | sudo install -o root -g rmqttd -m 0640 /dev/stdin /etc/rmqtt/plugins/rmqtt-http-api.toml
)
```

Keep the final deny rule. In 0.24.0 a callback HTTP error status can defer the decision to the ACL plugin.
The callback contract is HTTP 200 with a plain `allow` or `deny` response. Omit the superuser and cache headers.
Check CONNECT against the approved account, password and client ID together. Check the exact subscription filter
or published topic against that relay's scope. Keep the broker's log level at `warn` in 0.24.0 because the HTTP
API plugin logs its full configuration at `info`. The client-disconnect API requires the token on each request.
Politburo first persists the revocation in its VM-local journal and denies the credential, then calls
`DELETE /api/v1/clients/{clientid}` on the loopback API.
[Versioned RMQTT ACL](https://github.com/rmqtt/rmqtt/blob/0.24.0/docs/en_US/acl.md) · [Versioned HTTP auth plugin](https://github.com/rmqtt/rmqtt/blob/0.24.0/docs/en_US/auth-http.md)

## Start and verify the broker

```bash
sudo tee /etc/systemd/system/rmqttd.service >/dev/null <<'UNIT'
[Unit]
Description=RMQTT broker for Hopaganda Politburo
Wants=network-online.target
After=network-online.target

[Service]
User=rmqttd
Group=rmqttd
StateDirectory=rmqttd
WorkingDirectory=/var/lib/rmqttd
ExecStart=/usr/local/bin/rmqttd --config /etc/rmqtt/rmqtt.toml
Restart=on-failure
RestartSec=3s
NoNewPrivileges=yes
PrivateTmp=yes
ProtectHome=yes
ProtectSystem=strict
UMask=0077

[Install]
WantedBy=multi-user.target
UNIT
sudo systemd-analyze verify /etc/systemd/system/rmqttd.service
sudo systemctl daemon-reload
sudo systemctl enable --now rmqttd.service
sudo systemctl status rmqttd.service --no-pager
sudo ss -ltnp '( sport = :1883 or sport = :8883 or sport = :5363 or sport = :6060 )'
```

For this service expect `0.0.0.0:8883`, loopback RPC on `127.0.0.1:5363` and loopback management on
`127.0.0.1:6060`. Keep 1883 closed and callback port 9090 bound to loopback by Politburo. Check firewall exposure
from a second host. To support public IPv6, install and test an IPv6 listener as well. If the service fails, inspect
`sudo journalctl -u rmqttd.service -n 100 --no-pager`.

The client management API must return 401 without the token. Check both cases locally. Both commands are read-only.

```bash
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:6060/api/v1/health/check
printf 'header = "Authorization: Bearer %s"\n' "$(sudo cat /etc/politburo/rmqtt-admin.token)" |
  curl --config - -fsS http://127.0.0.1:6060/api/v1/health/check
```

With the broker DNS name and the trust certificate that will be installed on a relay, test the TLS endpoint
and confirm an anonymous MQTT connect is rejected. Run this from a relay-reachable network.

```bash
BROKER_HOST=mqtt.example.net
BROKER_CA=/path/to/broker-ca.pem
(
  set -eu
  openssl s_client -tls1_3 -connect "$BROKER_HOST:8883" -servername "$BROKER_HOST" \
    -verify_hostname "$BROKER_HOST" -verify_return_error -CAfile "$BROKER_CA" </dev/null
  mosquitto_sub -h "$BROKER_HOST" -p 8883 --cafile "$BROKER_CA" -V mqttv311 \
    -q 1 -t hopaganda/v1/relay/001122334455/set -W 3
)
```

The TLS 1.3 verification should succeed. The MQTT command should report a refused CONNECT before Politburo is available.

To see which version a relay actually negotiated, capture the server's handshake replies on the VM while the relay
connects. Neither the relay nor the broker logs the version. Each line shows the relay's address and the selected
version; `0x0304` is TLS 1.3. A TLS 1.2 handshake carries no such field and prints an empty version column.

```bash
sudo apt-get install -y tshark
sudo tshark -i any -f 'tcp src port 8883' -Y 'tls.handshake.type == 2' \
  -T fields -e ip.dst -e tls.handshake.extensions.supported_version
```

After Politburo is available, also test an enrolled test
account, a denied cross-relay subscription and an unavailable auth callback. Use test device credentials in
command-line tools. Keep TCP 9090 bound to loopback.

An earlier TLS 1.3-only variant of this pinned build, identical except for the protocol-version line, passed a
Linux amd64 loopback smoke test with a disposable callback fixture. Repeat it on the stock build. It negotiated
TLS 1.3, refused TLS 1.2, delivered retained content and denied invalid logins, cross-relay
subscriptions, relay writes to central content, and authentication while the callback was unavailable. The loopback
management API required the bearer token and disconnected an already connected test relay. That relay's reconnection
was then denied by the fixture. Clean Debian installation, the real Politburo callback and ESP32-S3 interoperability
remain commissioning checks.

## Politburo package contract

Install the Phase 1A binary and edited sample configuration. The command bootstraps the despot
on a fresh database. Use `admin reset-password` to replace an existing password.

```bash
POLITBURO_BIN=./hopaganda-politburo
POLITBURO_CONFIG=./politburo.toml
(
  set -eu
  test -x "$POLITBURO_BIN"
  test -r "$POLITBURO_CONFIG"
  getent passwd politburo >/dev/null || sudo adduser --system --group --no-create-home politburo
  sudo install -d -o root -g politburo -m 0750 /etc/politburo
  sudo install -d -o politburo -g politburo -m 0700 /var/lib/politburo
  sudo install -m 0755 "$POLITBURO_BIN" /usr/local/bin/hopaganda-politburo
  sudo install -o root -g politburo -m 0640 "$POLITBURO_CONFIG" /etc/politburo/politburo.toml
  sudo -u politburo /usr/local/bin/hopaganda-politburo --config /etc/politburo/politburo.toml admin bootstrap
)
```

Before enabling the unit, set the DNS names and certificate/key paths in the configuration, and install the TLS
files with access limited to the service. Phase 1A stores daily snapshots under the persistent state directory.
The callback listener, relay archives and revocation journal belong to later phases.

```bash
sudo tee /etc/systemd/system/politburo.service >/dev/null <<'UNIT'
[Unit]
Description=Hopaganda Politburo
Wants=network-online.target
After=network-online.target

[Service]
User=politburo
Group=politburo
StateDirectory=politburo
StateDirectoryMode=0700
WorkingDirectory=/var/lib/politburo
ExecStart=/usr/local/bin/hopaganda-politburo --config /etc/politburo/politburo.toml serve
Restart=on-failure
RestartSec=3s
NoNewPrivileges=yes
PrivateTmp=yes
ProtectHome=yes
ProtectSystem=strict
UMask=0077

[Install]
WantedBy=multi-user.target
UNIT
sudo systemd-analyze verify /etc/systemd/system/politburo.service
sudo systemctl daemon-reload
sudo systemctl enable --now politburo.service
sudo journalctl -u politburo.service -n 50 --no-pager
```

Check the device listener at `/health`, sign in to the operator listener and use the content API to
assign a default to a registered test relay. Verify the retained publication and rehearse a snapshot
restore before commissioning. [Deployment and recovery](deployment.md)
