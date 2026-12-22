# Local managed relay bench

Run Politburo and stock RMQTT 0.24.0 as your own user. Use a disposable relay on a trusted test LAN.
The device and MQTT listeners are reachable on that LAN. The operator listener, broker callbacks, management API
and broker RPC stay on loopback. Keep the temporary directory private. It contains TLS keys, relay credentials,
Wi-Fi settings, backups and the revocation journal. Reusing the directory preserves enrollment and trust.
A fresh directory creates a different certificate pin and different relay credentials.

## Build and configure

Use Bash, stable Rust, OpenSSL and curl. Start at the root of the Politburo checkout with its sibling repositories
in place. Point `rmqtt_bin` at a stock 0.24.0 binary, or build the tagged source without a system install.

```bash
cargo build --locked
politburo_bin="$PWD/target/debug/hopaganda-politburo"
umask 077
bench="$(mktemp -d "${TMPDIR:-/tmp}/politburo-bench.XXXXXXXX")"
mkdir -p "$bench/state" "$bench/plugins"
git clone --depth 1 --branch 0.24.0 https://github.com/rmqtt/rmqtt.git "$bench/rmqtt"
cargo +stable build --release --locked --manifest-path "$bench/rmqtt/Cargo.toml" -p rmqttd
rmqtt_bin="$bench/rmqtt/target/release/rmqttd"
"$rmqtt_bin" --version
```

Choose the host IPv4 address that the relay can reach. Replace the documentation address below and check that
the six selected ports are free on this host. This bench uses ports distinct from the Debian defaults.
Change the port variables if another bench uses any of them.

```bash
lan_ip=192.0.2.10
operator_port=64567
device_port=61843
mqtt_port=62939
callback_port=19090
management_port=16061
rpc_port=15363
ss -ltn
```

Create one certificate per listener. The device certificate has an IP SAN for the relay's device URL. The broker
certificate is the trust anchor distributed in enrollment. Make sure the host and relay clocks are set before trying
TLS. These bench certificates are valid for 30 days.

```bash
bench_cert() {
  local name="$1" address="$2"
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -noenc -sha256 -days 30 \
    -subj "/CN=$address" -addext "subjectAltName=IP:$address" \
    -addext "basicConstraints=critical,CA:FALSE" -addext "extendedKeyUsage=serverAuth" \
    -keyout "$bench/$name.key" -out "$bench/$name.pem"
}
bench_cert operator 127.0.0.1
bench_cert device "$lan_ip"
bench_cert mqtt "$lan_ip"
openssl x509 -in "$bench/device.pem" -outform DER | openssl dgst -sha256
openssl rand -hex 32 > "$bench/mqtt-password"
openssl rand -hex 32 > "$bench/management-token"
```

Configure separate MQTT authentication and ACL callbacks. The final deny rule covers requests the callback cannot
answer. Keep the broker's log level at `warn` because RMQTT 0.24.0 logs the HTTP API configuration at `info`.
Keep the management bearer token out of command arguments and logs.

```bash
cat > "$bench/politburo.toml" <<TOML
state_dir = "$bench/state"
[operator]
bind = "127.0.0.1:$operator_port"
certificate = "$bench/operator.pem"
key = "$bench/operator.key"
[device]
bind = "$lan_ip:$device_port"
certificate = "$bench/device.pem"
key = "$bench/device.key"
[mqtt]
host = "$lan_ip"
port = $mqtt_port
client_id = "politburo"
username = "politburo"
password_file = "$bench/mqtt-password"
ca = "$bench/mqtt.pem"
[broker_control]
bind = "127.0.0.1:$callback_port"
management = "127.0.0.1:$management_port"
management_token_file = "$bench/management-token"
TOML

cat > "$bench/rmqtt.toml" <<TOML
node.id = 1
rpc.server_addr = "127.0.0.1:$rpc_port"
log.to = "console"
log.level = "warn"
plugins.dir = "$bench/plugins"
plugins.default_startups = ["rmqtt-retainer", "rmqtt-auth-http", "rmqtt-http-api"]
plugins.disabled_default_startups = ["rmqtt-shared-subscription"]

[listener.tls.devices]
addr = "$lan_ip:$mqtt_port"
cert = "$bench/mqtt.pem"
key = "$bench/mqtt.key"
allow_anonymous = false
cross_certificate = false
max_packet_size = "32KB"
message_expiry_interval = "0s"
TOML

cat > "$bench/plugins/rmqtt-retainer.toml" <<'TOML'
storage.type = "ram"
max_retained_messages = 2048
max_payload_size = "16KB"
retained_message_ttl = "0s"
TOML

cat > "$bench/plugins/rmqtt-acl.toml" <<'TOML'
disconnect_if_pub_rejected = true
rules = [["deny", "all"]]
TOML

cat > "$bench/plugins/rmqtt-auth-http.toml" <<TOML
http_timeout = "3s"
deny_if_error = true
disconnect_if_pub_rejected = true

http_auth_req.url = "http://127.0.0.1:$callback_port/mqtt/auth"
http_auth_req.method = "post"
http_auth_req.headers = { content-type = "application/x-www-form-urlencoded" }
http_auth_req.params = { clientid = "%c", username = "%u", password = "%P", protocol = "%r", ipaddress = "%a" }

http_acl_req.url = "http://127.0.0.1:$callback_port/mqtt/acl"
http_acl_req.method = "post"
http_acl_req.headers = { content-type = "application/x-www-form-urlencoded" }
http_acl_req.params = { access = "%A", username = "%u", clientid = "%c", topic = "%t" }
TOML

{
  printf 'http_laddr = "127.0.0.1:%s"\nhttp_request_log = false\n' "$management_port"
  printf 'http_bearer_token = "%s"\n' "$(< "$bench/management-token")"
} > "$bench/plugins/rmqtt-http-api.toml"
```

## Bootstrap and start

Create the despot before starting the service. This reads the generated password from a private file and works
without a terminal. Retrieve that file privately when signing in. For subsequent starts, reuse the existing
database and skip bootstrap.

```bash
openssl rand -hex 24 > "$bench/despot-password"
"$politburo_bin" --config "$bench/politburo.toml" admin bootstrap --password-stdin < "$bench/despot-password"

"$politburo_bin" --config "$bench/politburo.toml" serve > "$bench/politburo.log" 2>&1 &
politburo_pid=$!
"$rmqtt_bin" --config "$bench/rmqtt.toml" > "$bench/rmqtt.log" 2>&1 &
broker_pid=$!
```

Once both processes are listening, check device HTTPS, operator HTTPS and the token-protected broker API. If a
process exits, inspect its log in the bench directory.

```bash
curl -fsS --cacert "$bench/device.pem" "https://$lan_ip:$device_port/health"
curl -fsS --cacert "$bench/operator.pem" "https://127.0.0.1:$operator_port/login" -o /dev/null
curl -sS -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:$management_port/api/v1/health/check"
printf 'header = "Authorization: Bearer %s"\n' "$(< "$bench/management-token")" |
  curl --config - -fsS "http://127.0.0.1:$management_port/api/v1/health/check"
```

Expect `ok` from device health, HTTP 401 without the management token and success with it. Open the operator URL
locally using the bench operator certificate. Use an SSH port forward if the browser runs on another host. Sign
in as `despot` and open the enrollment window. On the relay use `https://<LAN IP>:<device port>` as the device URL.
Compare the full certificate fingerprint and enrollment code before approval. Politburo provides the broker URL
and trust certificate during enrollment. Approve a display pairing before expecting it to receive content, or pair it from the relay's Politburo page with
the code the display shows.

## Stop and restart

Stop these two processes from the shell that started them. Reuse the same configuration to restart.

```bash
kill -TERM "$politburo_pid" "$broker_pid"
wait "$politburo_pid" "$broker_pid"
```

Broker retained state lives in RAM. After a restart, Politburo republishes desired revisions from its database,
and the relay republishes status. Keep the private bench directory if the relay will reconnect. When the bench is
retired, remove its enrollment from the test relay and dispose of the temporary state and credentials.

[Debian installation](install-debian.md) · [RMQTT 0.24.0](https://github.com/rmqtt/rmqtt/releases/tag/0.24.0)
