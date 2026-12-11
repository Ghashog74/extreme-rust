# hivectl

**English** · [Français](README.fr.md)

Cloud-free management of Wi-Fi access points over SSH. First driver: Extreme Networks / Aerohive running IQ Engine (validated on AP305C, IQ Engine 10.8r7).

You describe the desired state in YAML, `hivectl plan` shows what would change, `hivectl apply` applies it, verifies it, then saves it. Nothing goes through a vendor cloud.

## Download

Windows (x64) executables are published in the [releases](https://github.com/Ghashog74/extreme-rust/releases):

- `hivectl-gui.exe`: the desktop application. It uses WebView2, already present on up-to-date Windows 10 and 11.
- `hivectl.exe`: the command line (CLI, monitoring TUI, Prometheus exporter).

Both are standalone, no installer. SHA-256 checksums are in `SHA256SUMS.txt`.

## Layout

| Crate | Role |
|---|---|
| `hive-core` | Neutral model, `Driver` trait, diff, plans, executor, config layers, inventory, channel planner, alerts, driver registry. No SSH or vendor dependency. |
| `hive-transport` | SSH (russh): configurable algorithms, PTY, prompt, pagination, confirmations, error patterns, pinned host key. |
| `driver-iqengine` | IQ Engine driver. Parsers tested on real outputs (`tests/fixtures/`). |
| `driver-template` | Commented skeleton for a new vendor. |
| `hivectl` | Shared operations library, CLI, monitoring TUI, Prometheus exporter. |
| `hivectl-gui` | Desktop application (Tauri 2) on top of the same operations. |

## Building

Rust 1.88 or newer.

```sh
cargo install --path crates/hivectl                     # default drivers (iqengine)
cargo install --path crates/hivectl --features iqengine # explicit driver list
```

Each driver is a Cargo feature of `hivectl`: only compiled-in drivers are tried during detection.

## Desktop application

```sh
cargo build --release -p hivectl-gui
target/release/hivectl-gui.exe
```

It uses the same working folder as the CLI (`inventory.yaml`, `config/`, `backups/`): the current folder if it holds an inventory, otherwise the one chosen in Settings (default `Documents/hivectl`, or the `HIVECTL_HOME` variable). The interface is in French.

Pages:

- **Overview:** access points, clients per band, clients over time, alerts.
- **Access points:** inventory, groups and tags, detailed state of one device.
- **Configuration:** editor for the YAML layers, validation on save, effective config of a device.
- **Apply:** detailed plan with the exact commands, confirmation, per-step result.
- **Channels:** spectrum occupancy, proposed plan, write it into the config.
- **Backups:** save, read and compare two versions.
- **Discovery:** scan, add, adopt a factory-default device.
- **Console:** raw command on several devices in parallel.
- **Settings:** working folder, collection interval, keyring secrets.

The IBM Plex Sans and Plex Mono fonts are bundled (OFL license, `crates/hivectl-gui/ui/fonts/OFL.txt`).

## Secrets

No password in clear in any file: a YAML file holding a string where a reference is expected is rejected.

```yaml
password: { keyring: admin }    # system keyring (Windows Credential Manager, Keychain, Secret Service)
password: { env: HIVE_ADMIN }   # environment variable
```

```sh
hivectl secret set admin         # SSH password of the devices
hivectl secret set hive          # hive password
hivectl secret set wifi-home     # WPA2 passphrase
```

Commands carrying a secret are masked in plans, logs and error messages.

## Inventory

`inventory.yaml` (`--inventory` option, or `HIVECTL_INVENTORY`). Full example: [examples/inventory.yaml](examples/inventory.yaml).

```sh
hivectl device add 192.168.1.251 --tag site=home --tag role=floor
hivectl device add 192.168.1.252 --tag site=home --tag role=floor --driver iqengine
hivectl device list
hivectl device show AP305C-01        # live state: radios, SSIDs, clients, neighbours
hivectl device remove AP305C-02
```

`device add` connects, detects the model and firmware, picks the driver and pins the SSH host key fingerprint. The default name is the device hostname. A device whose host key changes is refused.

Groups: a device belongs to a group when it lists it under `groups:` or when its tags match the group's `match:`.

Targets, usable with `--target`: `all`, `group:floors`, `device:AP305C-01`, `tag:site=home`, or several separated by commas.

## Layered configuration

`config/` folder (`--config` option). Example: [examples/config](examples/config).

```text
config/global.yaml            every device
config/groups/<group>.yaml    devices of the group
config/devices/<name>.yaml    one device
```

Merge order, lowest to highest priority: `global`, then groups by increasing `priority` (then by name), then the device file. Maps are merged key by key, other values (numbers, strings, lists) replace the inherited value, and `null` removes an inherited value.

An unknown key is an error, so a typo never goes unnoticed.

Adding a device means one inventory entry, plus an optional `config/devices/<name>.yaml`.

## Plan and apply

```sh
hivectl plan                          # read-only, every device
hivectl plan --target group:floors --json
hivectl apply                         # shows the plan, asks for confirmation
hivectl apply --yes --parallel 2      # no question, two devices at a time
hivectl apply --no-commit             # live only, lost at the next reboot
```

For each device: read the state, check capabilities, diff, plan, then for each step apply, verify and roll back on failure. The configuration is saved (`save config` on IQ Engine) only at the end, once everything has been verified.

- **What the device cannot do** shows up in an `UNSUPPORTED` section of the plan, and `apply` refuses to go on without `--allow-unsupported`.
- **Management IP change:** always the last step. The command is sent without waiting for an answer, then hivectl reconnects on the new address with the same host key, verifies, saves and updates the inventory. If the device does not answer on the new address, nothing is saved and a reboot brings back the previous configuration.
- **Passphrases:** IQ Engine shows them masked (`***`), so hivectl cannot tell whether they changed. The plan says so, and `--force-secrets` pushes them anyway.
- **Renaming an SSID:** IQ Engine cannot do it. Declare the new one with `replaces: OldName`; hivectl creates the new SSID, then deletes the old one.

## Provisioning a new device

```sh
hivectl discover 192.168.1.0/24 --try-factory
hivectl device adopt 192.168.1.37 --name AP305C-03 --tag site=home --tag role=floor
```

`discover` looks for an open port 22, reads the ARP table to recognise vendor MAC prefixes and, with `--try-factory`, tries the factory credentials of the compiled-in drivers.

`adopt` logs in with the factory credentials and checks that the device runs its factory configuration (otherwise `--force`). It then replaces the admin password with the inventory one, checks the new password with a second login, and only then saves. Finally it adds the device to the inventory and applies its layered configuration, management IP included.

A reset IQ Engine device without a DHCP server takes 192.168.1.1/16, often the gateway address of a home network: provision it on a network where a DHCP server answers.

## Channel plan

```sh
hivectl channels                  # 1/6/11 and 80 MHz blocks without DFS
hivectl channels --dfs            # allow DFS channels (except weather radar 120-128)
hivectl channels --dfs --write    # write the result into config/devices/<name>.yaml
```

The plan is computed from the capabilities recorded by `device add`, without connecting. When there are more devices than free blocks, the sharing is reported.

## Parallel commands and backups

```sh
hivectl exec --target all "show station"
hivectl backup save                  # backups/<device>/<timestamp>.conf
hivectl backup list AP305C-01
hivectl backup diff backups/AP305C-01/20261203-200000.conf backups/AP305C-01/20261204-090000.conf
```

## Monitoring

```sh
hivectl monitor                      # TUI: devices, clients per band, radios, neighbours, alerts
hivectl alerts                       # one collection, exit code 2 when there are alerts
hivectl exporter --listen 0.0.0.0:9810
```

Alerts: 5 GHz client associated on 2.4 GHz (a client already seen on 5 GHz), channel overlap between devices, cloud agent (CAPWAP) enabled again, unreachable device.

Prometheus series: `hive_up`, `hive_uptime_seconds`, `hive_cloud_enabled`, `hive_radio_channel`, `hive_radio_channel_width_mhz`, `hive_radio_tx_power_dbm`, `hive_radio_noise_floor_dbm`, `hive_radio_utilization_percent`, `hive_clients`, `hive_client_rssi_dbm`, `hive_client_snr_db`, `hive_client_tx_rate_mbps`, `hive_client_rx_rate_mbps`, `hive_neighbors`, `hive_alert`.

```yaml
# prometheus.yml
scrape_configs:
  - job_name: hivectl
    static_configs: [{ targets: ["127.0.0.1:9810"] }]
```

## SSH

Default algorithms, most preferred first: modern KEX then `diffie-hellman-group14-sha1`, host keys `ssh-ed25519` down to `ssh-rsa`, GCM/ChaCha ciphers then `aes*-ctr`, MACs `hmac-sha2-*` then `hmac-sha1`. They can be narrowed in the inventory, globally or per device:

```yaml
defaults:
  ssh:
    mac: [hmac-sha1]
    cipher: [aes256-ctr, aes128-ctr]
```

On IQ Engine 10.8r7 (OpenSSH 10.0 on the device), the negotiated set is `mlkem768x25519-sha256`, `rsa-sha2-512`, `aes256-ctr`, `hmac-sha1`.

`hivectl probe <ip> -c "show version"` connects outside the inventory and prints the host key fingerprint, useful for troubleshooting. `--peek "<cmd>"` sends a command and shows the raw screen for 5 s without answering, then Ctrl-C: handy to discover a confirmation prompt.

Logs: `HIVECTL_LOG=info` (or `debug`, `hive_transport=trace`).

## Adding a vendor or a model

See [docs/writing-a-driver.md](docs/writing-a-driver.md).

## Tests

```sh
cargo test --workspace
```

- `hive-core`: model, diff, layers, inventory, channel planner, alerts. The executor is tested on simulated devices (`--features mock`), including the session drop on an IP change, a device unreachable after that change and the rollback after a failed verification.
- `driver-iqengine`: parsers and plans on real AP305C outputs (SSID and MAC addresses anonymised). The observed state, written as YAML, must produce an empty plan.

## License

At your option, [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). The IBM Plex fonts are under the OFL 1.1.
