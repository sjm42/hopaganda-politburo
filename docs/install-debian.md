# Install on Debian

This runbook targets a clean Debian 13 VM with systemd and a sudo-capable build account. The broker steps build stock RMQTT 0.24.0
with a TLS-only listener. RMQTT can use the same self-signed leaf as device HTTPS, or a leaf issued by a
private broker CA. Relays receive broker trust through enrollment and pin the device HTTPS leaf separately.
Provide a separate operator HTTPS certificate or terminate operator HTTPS at nginx.

## Configure UFW

Apply the firewall before starting Politburo or RMQTT. This is the inbound port layout for the example
configuration and the broker setup in this runbook. If you change a listener port, use the actual port in UFW
and in any VM-provider firewall or router port forward.

Politburo has separate operator and device listeners. The operator listener serves the web GUI and operator
API (`/api/v1`). The device HTTPS listener serves the relay API (`/device/v1`) and `/health`. The usual
relay rules allow device HTTPS and MQTT. With nginx, allow web traffic to nginx and keep the operator
backend on loopback.

| TCP port | Listener | Where to allow it |
|---|---|---|
| 22 or your SSH port | SSH | Your management IP or VPN subnet |
| 80 | nginx HTTP | Public for Certbot HTTP-01 and HTTPS redirects when using nginx |
| 443 | nginx HTTPS | Operator clients when using nginx |
| 63749 | Device HTTPS API | Relay networks |
| 62483 | RMQTT over TLS | Relay networks |
| 65317 | Operator GUI and API backend | Loopback only with nginx or SSH. Direct HTTPS can bind to a private management address. |
| 9090, 6060, 5363 | Politburo callbacks, RMQTT management and RMQTT RPC | Loopback only |
| 1883 | Plaintext MQTT | Closed |

Check that the chosen ports are free on the VM. The example uses ports above the usual Linux automatic
source-port range. If the VM uses a customized range, inspect it with `sysctl net.ipv4.ip_local_port_range`.
[Linux IP settings](https://docs.kernel.org/networking/ip-sysctl.html#ip-variables)

### Add Politburo to an existing UFW policy

On a VM where UFW is already active, keep the current SSH rules and default policies. Review the
incoming policy and existing rules first. The source restrictions below assume unmatched inbound
traffic is denied. Use the actual listener ports and the source address or subnet the VM sees for
each relay site, such as its VPN subnet or public NAT address.

```bash
sudo ufw status verbose
sudo ufw status numbered

RELAY_CIDR=198.51.100.0/24    # Replace with the relay site's source subnet.
DEVICE_PORT=63749              # Match [device].bind in Politburo.
MQTT_TLS_PORT=62483            # Match the RMQTT TLS listener address.

sudo ufw allow in proto tcp from "$RELAY_CIDR" to any port "$DEVICE_PORT" comment 'Politburo device HTTPS'
sudo ufw allow in proto tcp from "$RELAY_CIDR" to any port "$MQTT_TLS_PORT" comment 'RMQTT TLS'
sudo ufw status numbered
```

Repeat the two allow rules for each relay subnet. UFW applies new rules immediately. Check for any
earlier matching rule that would override the new ones, then run the
[reachability checks](#verify-firewall-access). Keep operator HTTPS private and broker control on loopback.
[Debian UFW manual](https://manpages.debian.org/trixie/ufw/ufw.8.en.html)

### Enable UFW on a fresh VM

Keep the VM console available and leave your current SSH session open. In an SSH shell,
`printf '%s\n' "$SSH_CONNECTION"` shows the client address in the first field and the VM's SSH port in the
fourth. Use the source address the VM sees, which may be your VPN, bastion or NAT address. Replace the example
CIDRs below. Use a single host address with `/32` for IPv4 or `/128` for IPv6 if only one address needs access.

```bash
sudo apt-get update
sudo apt-get install -y ufw
sudo ufw status verbose
grep '^IPV6=' /etc/default/ufw
```

Keep `IPV6=yes` in `/etc/default/ufw` so UFW also filters IPv6. The supplied device and MQTT listeners use IPv4.
If you add IPv6 listeners, add the corresponding IPv6 source rules and test them before publishing AAAA records.
If UFW is already active, use the [existing-policy procedure](#add-politburo-to-an-existing-ufw-policy) above.

```bash
ADMIN_CIDR=192.0.2.10/32      # Replace with the SSH client or management network.
SSH_PORT=22                   # Replace with the port sshd listens on in the VM.
RELAY_CIDR=198.51.100.0/24    # Replace with the relay site's public egress or VPN subnet.

sudo ufw allow in proto tcp from "$ADMIN_CIDR" to any port "$SSH_PORT" comment 'SSH management'
sudo ufw default deny incoming
sudo ufw default allow outgoing
sudo ufw allow in proto tcp from "$RELAY_CIDR" to any port 63749 comment 'Politburo device HTTPS'
sudo ufw allow in proto tcp from "$RELAY_CIDR" to any port 62483 comment 'RMQTT TLS'
sudo ufw show added
```

Repeat the two relay rules for each relay network. If relays have changing public addresses and need direct
Internet access, use `RELAY_CIDR=0.0.0.0/0` for those two rules. Keep SSH restricted to your management sources.
Keep the operator listener on `127.0.0.1:65317` with nginx or SSH tunneling, or use the
[private operator listener](#allow-direct-operator-access-over-a-management-vpn) below. Keep the three broker
control listeners bound to loopback.

Review the rules, enable UFW, then establish a **new** SSH session from the permitted network before closing
the current one. If you lose SSH access, use the VM console to correct the rule or run `sudo ufw disable` and
correct it before re-enabling.

```bash
sudo ufw enable
sudo ufw status verbose
sudo ufw status numbered
```

### Allow direct operator access over a management VPN

For SSH tunneling to Politburo's own HTTPS listener, keep the default loopback bind and use the SSH rule already
in place. For direct VPN access, set `[operator].bind` to the VM's VPN address on port 65317, configure
`[operator].certificate` and `[operator].key` for the URL clients will use, and allow the listener only from
the management subnet. Replace both example addresses.

```bash
MANAGEMENT_CIDR=192.0.2.0/24
OPERATOR_IP=192.0.2.20        # The VM's VPN address in [operator].bind.
OPERATOR_PORT=65317
sudo ufw allow in proto tcp from "$MANAGEMENT_CIDR" to "$OPERATOR_IP" port "$OPERATOR_PORT" comment 'Politburo operator HTTPS'
```

### Verify firewall access

For direct operator HTTPS on the default loopback binding, run this from your workstation using your SSH host and
port. Open
`https://localhost:65317` if the operator certificate covers `localhost` and your browser trusts it. If the
certificate uses a DNS name, resolve that name to `127.0.0.1` on your workstation and use it in the URL.

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:65317:127.0.0.1:65317 -p 22 ops@politburo.example.test
```

After both services start, check their bind addresses on the VM.

```bash
sudo ss -ltnp '( sport = :65317 or sport = :63749 or sport = :62483 or sport = :9090 or sport = :6060 or sport = :5363 or sport = :1883 )'
```

From a relay network, verify device HTTPS with
`curl --fail --cacert /path/to/device-fullchain.pem https://device.example.test:63749/health` and run the
[broker TLS check](#start-and-verify-the-broker). From outside the management network, confirm TCP 65317,
9090, 6060, 5363 and 1883 are unreachable at the VM's network address. If you restricted relay sources,
also check that 63749 and 62483 are unreachable from a network outside that allowlist.
[Debian UFW manual](https://manpages.debian.org/trixie/ufw/ufw.8.en.html)

### Move an existing installation to the new ports

Explicit ports in installed TOML files take precedence. For a cutover, update the UFW rules and any upstream
firewall first. Change both Politburo HTTPS binds, the RMQTT TLS bind, `[mqtt].port` and any
`[broker_control].relay_uri` override. Update operator bookmarks, tunnels and API client URLs.

Already-enrolled relays have a stored device HTTPS URL and broker URI. Keep their old endpoints reachable
during the transition or coordinate re-enrollment with the new URLs. After restarting the services, verify
operator access and relay check-ins on the new endpoints before removing the old firewall rules.

## Build and set up Politburo

Build from the Politburo checkout with `hopaganda-proto`, `hopaganda-render` and `hopaganda-relay` checked out
beside it. Use stable Rust, a C compiler, CMake, Clang and libclang. The dependency list under the broker build
also covers these build tools. Keep the Cargo lockfile for reproducible registry dependency versions.

Previews compile the company logo into the binary, as the relay firmware does. Before building, copy the same
private logo the relays use to `../hopaganda-render/branding/company-logo.png`, or set `HOPAGANDA_LOGO` to its
path. Without it, previews omit the logo that displays show. Git ignores the branding directory.

```bash
cargo build --release --locked
cargo test --locked --offline
```

Install the binary and a copy of [the example configuration](../politburo.example.toml). Use the installation
and systemd commands below, with `target/release/hopaganda-politburo` as the binary and the edited copy as the
configuration. The device listener always needs its own certificate and key. Configure both operator TLS files
for direct HTTPS or omit both for [nginx](#run-the-operator-ui-and-api-behind-nginx). Keep private key access
restricted to the services that load them.
Set the MQTT host to the DNS name in its certificate, install the trusted broker CA and put the Politburo account
password in the configured password file, readable only by the service account and host administrators.
The service verifies the broker over TLS 1.3 and keeps accepting operator edits during broker outages.

Bootstrap the despot with the installation command below. Use `admin reset-password` with the service stopped
to change it. The next server process requires a fresh sign-in.

Use [broker callbacks](#configure-the-broker) for production accounts. The configuration's
`[mqtt]` section describes the central publisher. The despot uses **Relay management** at `/manage` to open
enrollment for 15 minutes. Compare the displayed certificate fingerprint and six-digit relay code on the
operator and relay pages before approval. Review which settings to import. Provide replacements in the
relay's policy if the import leaves its Wi-Fi empty. After a relay confirms its credentials, assign default
content through the operator API and approve its pending displays.
[Operator API](service.md#phase-1a-api) · [Device interface](service.md#phase-1b-device-interface)

Copy **Relay enrollment URL** from **Relay management** into the relay's Politburo page. Politburo combines
the configured device port with a single usable DNS name from the device certificate, or a single usable
IPv4 SAN when there is no such DNS name. For a certificate with multiple names, or to choose a different
matching address, set `enrollment_host = "device.example.test"` under `[device]` and restart Politburo.
Use a hostname or IPv4 address that relays can reach and that matches the device certificate SAN.

The shared certificate example gives `https://device.example.test:63749` for enrollment. Politburo hands out
`mqtts://device.example.test:62483` from its MQTT configuration unless a relay URI is set explicitly.

### Run the operator UI and API behind nginx

On the same VM, configure `[operator]` as follows. Keep the `[device]` and `[mqtt]` sections pointed at their
own endpoints and trust files.

```toml
[operator]
bind = "127.0.0.1:65317"
```

Omit both operator `certificate` and `key` for this mode, then restart Politburo. Use the nginx HTTPS URL for
browser login. The login and session cookies retain their `__Host-` names and `Secure` flags, so direct
plain-HTTP access is unsuitable for browser login. [Secure cookie requirements](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Set-Cookie#cookie_prefixes)

**Keep TCP 63749 and 62483 direct to Politburo and RMQTT.** The Certbot certificate belongs only to nginx.
A relay pins the exact device HTTPS leaf, so automatic leaf renewal on 63749 would break its pin. On 62483
relays verify the broker hostname using the PEM supplied at enrollment. See the
[shared certificate setup](#reuse-the-device-https-certificate-for-mqtt).

Replace `politburo.example.test` with your operator DNS name everywhere below. Point its DNS records to the VM.
Allow TCP 443 to nginx and TCP 80 for HTTP-01 validation and redirects in UFW and any upstream firewall.
Leave TCP 65317 on loopback. If you publish an AAAA record, add `listen [::]:80;` to each HTTP block below
before requesting the certificate and `listen [::]:443 ssl;` to the final HTTPS block.

```bash
sudo apt-get install -y nginx certbot python3-certbot-nginx
sudo ufw allow 80/tcp comment 'nginx HTTP and ACME'
sudo ufw allow 443/tcp comment 'nginx operator HTTPS'
```

If Certbot already manages the operator certificate, use the existing certificate paths in the final site below.
Otherwise, start with this HTTP-only site in `/etc/nginx/sites-available/politburo` for certificate issuance.

```nginx
server {
    listen 80;
    server_name politburo.example.test;
    location / { return 404; }
}
```

```bash
sudo ln -s /etc/nginx/sites-available/politburo /etc/nginx/sites-enabled/politburo
sudo nginx -t
sudo systemctl reload nginx
sudo certbot certonly --nginx -d politburo.example.test
```

Replace the site with the following config. The 10 MiB nginx limit leaves room for multipart uploads of relay
images (about 3.4 MB) and display packages (about 1.4 MB). Politburo enforces its own firmware limits.

```nginx
server {
    listen 80;
    server_name politburo.example.test;
    location / { return 308 https://politburo.example.test$request_uri; }
}

server {
    listen 443 ssl;
    server_name politburo.example.test;
    ssl_certificate /etc/letsencrypt/live/politburo.example.test/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/politburo.example.test/privkey.pem;
    ssl_protocols TLSv1.3;
    add_header Strict-Transport-Security "max-age=31536000" always;

    client_max_body_size 10m;
    client_body_timeout 60s;
    location / {
        proxy_pass http://127.0.0.1:65317;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Connection "";
        proxy_connect_timeout 5s;
        proxy_send_timeout 120s;
        proxy_read_timeout 120s;
    }
    # Open operator pages poll this change counter every ten seconds. Keep it out of the access log.
    location = /api/v1/changes {
        access_log off;
        proxy_pass http://127.0.0.1:65317;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Connection "";
        proxy_connect_timeout 5s;
        proxy_read_timeout 10s;
    }
}
```

```bash
sudo nginx -t
sudo systemctl reload nginx
curl -fsS -o /dev/null -w '%{http_code}\n' https://politburo.example.test/login
sudo certbot renew --dry-run
```

Sign in through the public HTTPS URL and verify the firmware upload form. Keep a Certbot deploy hook that
reloads nginx when its certificate renews. Politburo in loopback HTTP mode needs no renewal hook. Retire any
Certbot hook that copies certificates into the RMQTT or device HTTPS paths when switching those endpoints
to your own certificates. Keep device certificate replacement a separate, deliberate re-enrollment procedure.
[Certbot deploy hooks](https://eff-certbot.readthedocs.io/en/stable/using.html#renewing-certificates) ·
[nginx proxy directives](https://nginx.org/en/docs/http/ngx_http_proxy_module.html)

### Create the device HTTPS certificate

Set the DNS name, IP address, or both to the exact device listener address in the relays' HTTPS URL. If MQTT
shares this certificate, use the same hostname on both ports or add the MQTT hostname as a second SAN.
Restrict file access to the service account and host administrators. This block installs a self-signed
ECDSA P-256 leaf with a 20-year validity period starting one day ago. Run it before enrollment on a host
with a correct UTC clock. It stops if the certificate or key file already exists.
[OpenSSL signing and validity options](https://docs.openssl.org/3.5/man1/openssl-ca/)

```bash
DEVICE_DNS=device.example.test  # Leave empty when the relays use only an IP address.
DEVICE_IP=                    # Optional. Use an unbracketed IPv4 or IPv6 address.
BROKER_DNS=                   # Optional second DNS name when MQTT uses this certificate.
(
  set -eu
  umask 077
  test -n "$DEVICE_DNS$DEVICE_IP"
  case "$DEVICE_DNS" in *[!A-Za-z0-9.-]*) exit 1 ;; esac
  case "$DEVICE_IP" in *[!0-9A-Fa-f:.]*) exit 1 ;; esac
  case "$BROKER_DNS" in *[!A-Za-z0-9.-]*) exit 1 ;; esac
  getent passwd politburo >/dev/null || sudo adduser --system --group --no-create-home politburo
  sudo install -d -o root -g politburo -m 0750 /etc/politburo
  sudo test ! -e /etc/politburo/device-fullchain.pem
  sudo test ! -e /etc/politburo/device-key.pem
  work="$(mktemp -d)"
  trap 'rm -rf -- "$work"' EXIT
  cd "$work"
  : > index.txt
  printf '%s\n' 1000 > serial
  cat > device.cnf <<'OPENSSL'
[ca]
default_ca = device
[device]
database = index.txt
serial = serial
new_certs_dir = .
default_md = sha256
policy = names
x509_extensions = leaf
[names]
commonName = supplied
[leaf]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = @names_for_relay
[names_for_relay]
OPENSSL
  if test -n "$DEVICE_DNS"; then printf 'DNS.1 = %s\n' "$DEVICE_DNS" >> device.cnf; fi
  if test -n "$DEVICE_IP"; then printf 'IP.1 = %s\n' "$DEVICE_IP" >> device.cnf; fi
  if test -n "$BROKER_DNS"; then printf 'DNS.2 = %s\n' "$BROKER_DNS" >> device.cnf; fi
  start="$(date -u -d '1 day ago' '+%Y-%m-%d %H:%M:%S UTC')"
  not_before="$(date -u -d "$start" +%Y%m%d%H%M%SZ)"
  not_after="$(date -u -d "$start +20 years" +%Y%m%d%H%M%SZ)"
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -out device-key.pem
  openssl req -new -key device-key.pem -subj "/CN=${DEVICE_DNS:-$DEVICE_IP}" -out device.csr
  openssl ca -batch -selfsign -notext -config device.cnf -keyfile device-key.pem \
    -in device.csr -out device-fullchain.pem -startdate "$not_before" -enddate "$not_after"
  if test -n "$DEVICE_DNS"; then
    openssl verify -check_ss_sig -purpose sslserver -CAfile device-fullchain.pem \
      -verify_hostname "$DEVICE_DNS" device-fullchain.pem
  fi
  if test -n "$DEVICE_IP"; then
    openssl verify -check_ss_sig -purpose sslserver -CAfile device-fullchain.pem \
      -verify_ip "$DEVICE_IP" device-fullchain.pem
  fi
  if test -n "$BROKER_DNS"; then
    openssl verify -check_ss_sig -purpose sslserver -CAfile device-fullchain.pem \
      -verify_hostname "$BROKER_DNS" device-fullchain.pem
  fi
  sudo install -o root -g politburo -m 0640 device-key.pem /etc/politburo/device-key.pem
  sudo install -o root -g politburo -m 0640 device-fullchain.pem /etc/politburo/device-fullchain.pem
  openssl x509 -in device-fullchain.pem -noout -dates -ext subjectAltName
  openssl x509 -in device-fullchain.pem -outform DER | sha256sum
)
```

The example configuration points to these paths. Compare the printed SHA-256 with the fingerprint on the
operator page and on the relay during enrollment. The relay pins the leaf DER and checks the URL host
against its SAN and the validity dates against its clock. A replacement leaf changes the pin and requires
deliberate re-enrollment. Politburo refuses to start its device listener with an Ed25519 leaf, a leaf
missing a DNS or IP SAN, or a leaf outside its validity period.

### Optional integration tests

With RMQTT 0.24.0 available as `rmqttd` on PATH, run the opt-in tests:

```bash
cargo test --locked --offline -- --ignored
```

Set `RMQTTD` to an absolute binary path to select another installation. The broker tests start their own
loopback listeners with temporary TLS and RAM-only retained state. The portable-core test uses fictional
static accounts and checks retained rebuild after restarting the broker and a Politburo process. The managed test runs the real callback and disconnect code
with a contract-based relay client. The fleet simulation uses the real portable core for 20 relays and
100 BLE display clients without a broker.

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
database and its associated files together if moving them aside for recovery. Carry over the current
`revocations.jsonl`, `firmware/` and `backups/` separately. Database snapshots contain metadata, while the
files and the live revocation journal stay in the state directory. A database with enrolled relays requires
its journal to start. [Deployment and recovery](deployment.md#local-and-host-recovery)

### Database-only restore

Rehearse this with a disposable copy first. Schedule a maintenance window, verify the snapshot, and restrict
relay access to device HTTPS and MQTT while reviewing the restored state. Stop Politburo and the installed
broker. Restarting the broker clears its RAM-only retained state, including topics created after the snapshot.

```bash
(
  set -eu
  state=/var/lib/politburo
  snapshot="$state/manual-snapshot.db"
  sudo test -f "$snapshot"
  sudo systemctl stop politburo.service rmqttd.service
  rescue="$(sudo mktemp -d "$state/pre-restore.XXXXXXXX")"
  for name in politburo.db politburo.db-wal politburo.db-shm politburo.db-journal; do
    if sudo test -e "$state/$name"; then
      sudo mv -- "$state/$name" "$rescue/"
    fi
  done
  sudo install -o politburo -g politburo -m 0600 "$snapshot" "$state/politburo.db"
  sudo systemctl start rmqttd.service politburo.service
)
```

Use the configured state directory and select the completed snapshot. Keep the live `revocations.jsonl`,
`firmware/` and `backups/` in place. The rescue directory holds the displaced database and its sidecars.
Review the restored defaults, pairings and retired displays against operational records before reopening relay
access. A record created after the snapshot may need to be reapplied. Confirm earlier revocations still deny
credentials. Review the service logs for MQTT reconnect and retained rebuild. After reopening relay access,
verify each relay's revision check, publication and acceptance, then confirm display check-ins and applied
frames. If a relay is fenced because it holds a newer revision, resolve the policy or credentials before clearing
the fence. Verify archive and firmware files referenced by the snapshot are still available.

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
  cargo +stable install rmqttd --version 0.24.0 --locked --root "$work"
  sudo install -m 0755 "$work/bin/rmqttd" /usr/local/bin/rmqttd
  /usr/local/bin/rmqttd --version
)
```

Expected version begins with `rmqtt/0.24.0`. [Rust installation](https://rust-lang.org/tools/install/)

## Configure the broker

Keep the final deny rule and leave account provisioning to the Politburo callback. Use static accounts only
with disposable tests. Configure `[broker_control].bind` and `[broker_control].management` to match the
loopback addresses below. Set `[broker_control].relay_uri` if relays need a different broker endpoint than
the service uses. The PEM file in `[mqtt].ca` must verify both broker identities.

### Reuse the device HTTPS certificate for MQTT

On the same VM, RMQTT can serve the device HTTPS self-signed ECDSA P-256 certificate and key. Politburo
hands out the exact public leaf in `mqtt.ca` during enrollment. ESP-MQTT trusts that self-signed leaf
directly, while device HTTPS uses the enrolled SHA-256 pin. Keep `CA:FALSE`. Both broker hostnames,
the one Politburo connects to and the one relays use, must match a SAN on the certificate.
[Mbed TLS certificate verification](https://mbed-tls.readthedocs.io/projects/api/en/development/api/group/group__x509__module/)

With one name for both listeners, set `[mqtt].host` to the device HTTPS hostname, `[mqtt].port` to
`62483` and `[mqtt].ca` to `/etc/politburo/mqtt-ca.pem`. Omit `[broker_control].relay_uri` so enrollment
uses the same host and port. The device HTTPS URL still uses port `63749`. An existing certificate with
that hostname in its SAN can be used as-is.

The block below defaults to the shared certificate. It installs files with each service's own permissions
and puts only the public leaf into the MQTT trust file.

To keep a separate broker certificate instead, point `BROKER_CERT` at the private-CA-issued broker chain
(leaf first), `BROKER_KEY` at its key and `BROKER_CA` at the public CA certificate. Keep the CA signing
key off the VM. In either case the server key must be usable by an unattended service.

```bash
BROKER_CERT=/etc/politburo/device-fullchain.pem
BROKER_KEY=/etc/politburo/device-key.pem
BROKER_CA=/etc/politburo/device-fullchain.pem
(
  set -eu
  sudo test -r "$BROKER_CERT"
  sudo test -r "$BROKER_KEY"
  sudo test -r "$BROKER_CA"
  getent passwd rmqttd >/dev/null || sudo adduser --system --group --no-create-home rmqttd
  getent passwd politburo >/dev/null || sudo adduser --system --group --no-create-home politburo
  sudo install -d -o root -g rmqttd -m 0750 /etc/rmqtt /etc/rmqtt/plugins /etc/rmqtt/tls
  sudo install -d -o root -g politburo -m 0750 /etc/politburo
  sudo install -o root -g rmqttd -m 0640 "$BROKER_CERT" /etc/rmqtt/tls/fullchain.pem
  sudo install -o root -g rmqttd -m 0640 "$BROKER_KEY" /etc/rmqtt/tls/key.pem
  sudo install -o root -g politburo -m 0640 "$BROKER_CA" /etc/politburo/mqtt-ca.pem
)
```

If relays are already enrolled with different MQTT trust, coordinate re-enrollment before switching.
Restart RMQTT and Politburo after changing the broker certificate or trust file, then verify both clients
can connect. Sharing also shares the private key. Replacing the shared leaf means updating both listeners
and enrolling relays again for the new HTTPS pin and MQTT trust. With a separate broker CA, a new broker
leaf for the same hostname under that CA can be deployed with an RMQTT restart and the existing relay trust.

### Configure RMQTT listeners and callbacks

Install these settings on a fresh VM. The only MQTT listener is TLS on TCP 62483, bound to IPv4. RMQTT's internal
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
addr = "0.0.0.0:62483"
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
http_auth_req.params = { clientid = "%c", username = "%u", password = "%P", protocol = "%r", ipaddress = "%a" }

http_acl_req.url = "http://127.0.0.1:9090/mqtt/acl"
http_acl_req.method = "post"
http_acl_req.headers = { content-type = "application/x-www-form-urlencoded" }
http_acl_req.params = { access = "%A", username = "%u", clientid = "%c", topic = "%t" }
TOML
```

`ipaddress = "%a"` passes the client's address, which Politburo shows as where a relay connects from. It is
optional: without it, Politburo shows only the address of the relay's device HTTPS requests. Restart RMQTT after
adding it to an existing file.

For the sample configuration, create the central publisher's password file once:

```bash
if ! sudo test -e /etc/politburo/mqtt-password; then
  openssl rand -hex 32 |
    sudo install -o root -g politburo -m 0640 /dev/stdin /etc/politburo/mqtt-password
fi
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
sudo ss -ltnp '( sport = :1883 or sport = :62483 or sport = :5363 or sport = :6060 )'
```

For this service expect `0.0.0.0:62483`, loopback RPC on `127.0.0.1:5363` and loopback management on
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
BROKER_HOST=device.example.test  # Use the actual MQTT hostname.
BROKER_CA=/path/to/mqtt-ca.pem   # The shared public leaf or the private broker CA.
(
  set -eu
  openssl s_client -tls1_3 -connect "$BROKER_HOST:62483" -servername "$BROKER_HOST" \
    -verify_hostname "$BROKER_HOST" -verify_return_error -CAfile "$BROKER_CA" </dev/null
  mosquitto_sub -h "$BROKER_HOST" -p 62483 --cafile "$BROKER_CA" -V mqttv311 \
    -q 1 -t hopaganda/v1/relay/001122334455/set -W 3
)
```

The TLS 1.3 verification should succeed. The MQTT command should report a refused CONNECT before Politburo is available.

To see which version a relay actually negotiated, capture the server's handshake replies on the VM while the relay
connects. Neither the relay nor the broker logs the version. Each line shows the relay's address and the selected
version; `0x0304` is TLS 1.3. A TLS 1.2 handshake carries no such field and prints an empty version column.

```bash
sudo apt-get install -y tshark
sudo tshark -i any -f 'tcp src port 62483' -Y 'tls.handshake.type == 2' \
  -T fields -e ip.dst -e tls.handshake.extensions.supported_version
```

After Politburo is available, also test an enrolled test
account, a denied cross-relay subscription and an unavailable auth callback. Use test device credentials in
command-line tools. Keep TCP 9090 bound to loopback.

The automated loopback tests cover the stock broker with the real Politburo callbacks. They exercise retained
delivery, callback authorization, management API disconnect and denial after revocation. Clean Debian
installation and ESP32-S3 interoperability remain commissioning checks.

## Politburo package contract

Install the binary and edited sample configuration. The command bootstraps the despot
on a fresh database. Use `admin reset-password` to replace an existing password.

```bash
POLITBURO_BIN=./target/release/hopaganda-politburo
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
files with access limited to the service. Install the MQTT password and management token files before starting.
Keep the device listener and broker reachable by relays. Keep the operator listener private and all broker
control endpoints on loopback. The state directory contains the database, its daily snapshots, the revocation
journal, firmware files and relay archives.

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

The journal starts each run with `Hopaganda Politburo starting version=…`, then `Politburo listeners ready`.
Politburo logs its own events at info level and other libraries' warnings. Set `RUST_LOG` in the unit, such as
`Environment=RUST_LOG=debug`, to replace that filter.

Check the device listener at `/health`, open the enrollment window at `/manage` and enroll a test relay.
Use the content API to assign a default. Verify retained delivery and rehearse a snapshot restore with the
current revocation journal before commissioning. [Deployment and recovery](deployment.md)
