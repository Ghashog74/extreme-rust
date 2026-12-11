# Writing a driver

**English** · [Français](writing-a-driver.fr.md)

A driver translates the neutral model of `hive-core` into a vendor CLI, and back. The core knows no vendor: adding a model or a vendor touches neither `hive-core` nor `hive-transport`.

## New model of an existing vendor

Most of the time it is enough to:

1. capture the real outputs of the model's `show` commands into `crates/driver-<vendor>/tests/fixtures/<model>-<firmware>/`, after removing anything identifying (SSID, MAC addresses, keys);
2. make the parser tests pass on these fixtures (add format variants if needed);
3. return its capabilities from `capabilities()`, based on `info.model` and `info.firmware`: bands, maximum width, allowed channels, features.

A feature missing from the capabilities is reported to the user as unsupported: only list what has been verified.

## New vendor

1. Copy `crates/driver-template` to `crates/driver-<vendor>` and add it to the `members` of the root `Cargo.toml`.
2. Add a feature in `crates/hivectl/Cargo.toml`:

   ```toml
   [features]
   openwrt = ["dep:driver-openwrt"]

   [dependencies]
   driver-openwrt = { path = "../driver-openwrt", optional = true }
   ```

3. Register it in `crates/hivectl/src/app.rs`, function `registry()`:

   ```rust
   #[cfg(feature = "openwrt")]
   r.register(Arc::new(driver_openwrt::OpenWrtDriver));
   ```

4. Build with `cargo build -p hivectl --features iqengine,openwrt`.

## The `Driver` trait methods

| Method | Role |
|---|---|
| `id()` | Short, stable id (`iqengine`, `openwrt`): name in the inventory, feature name, key of the extensions. |
| `cli_profile()` | Prompt regex (last line on screen), error patterns, pager, confirmations, setup commands. |
| `detect(session)` | One cheap command. Returns `Ok(None)` when the device is not from this vendor. Never changes anything: every compiled-in driver is tried in turn. |
| `capabilities(info)` | What the model can do. |
| `read_state(session, info)` | Observed state: the config in the same `DeviceConfig` as the desired state, plus radios, clients and neighbours. |
| `plan(input)` | Translates each neutral `Change` of `input.changes` into `Step`s. |
| `apply(session, step)` | Default: sends the commands in order. Override only if needed. |
| `commit(session)` | Makes the config persistent (`save config`, `write memory`, `uci commit`…). |
| `discard(session)` | Optional: throws away what is not saved (often a reboot). |
| `set_admin_password(...)` | Optional: used by `device adopt`. Must not save. |
| `collect_metrics(session, info)` | Radios, clients, neighbours, cloud agent, uptime. |
| `backup(session)` | Running config as text, for timestamped backups. |
| `factory_defaults()` | Optional: factory credentials, fallback address, MAC prefixes (discovery and adoption). |

## The contract of a `Step`

Each step carries:

- `commands`: the CLI lines. A command holding a secret is built with `Command::secret(text, display)`: only `display` shows up in the plan, the logs and the errors.
- `verify`: `Verify::ReadBack` (reads the state again and checks that the step's changes left the diff), `Verify::Output` (regex on a command output) or `Verify::None`.
- `effect`: `None`, `ClientsDisconnect`, `RequiresReboot` or `DropsSession { new_address }`.
- `rollback`: `Commands(...)` (inverse commands), `DiscardUnsaved` (only dropping unsaved changes undoes the step) or `None`.
- `phase`: the execution order. Steps are sorted by phase: `System`, `Security`, `Ssid`, `Radio`, `Hive`, `Cleanup`, `Routing`, `Management`.
- `changes`: the neutral `Change`s the step performs (added automatically by the template).

Rules checked by `build_plan`, which refuses a plan that breaks them:

- at most one `DropsSession` step, in the `Management` phase, in last position;
- a `detached()` command (sent without waiting for the prompt) only exists in the step that drops the session, and it is its last command.

A change the driver cannot translate must return `DriverError::Unsupported`, never be silently ignored.

## Vendor specifics

What has no neutral equivalent goes through typed extensions:

```rust
#[derive(Serialize, Deserialize, Default)]
pub struct MyConfig { pub radio_profiles: BTreeMap<Band, String> }
impl Extension for MyConfig { const KEY: &'static str = "myvendor"; }

let cfg: MyConfig = input.desired.extensions.get()?.unwrap_or_default();
```

```yaml
extensions:
  myvendor:
    radio_profiles: { 5ghz: HIGH5G }
```

The IQ Engine driver also stores its observed details (interfaces, radio profiles, security objects) in `DeviceState.extensions`, under another key (`iqengine-state`), so that its planner can use them.

## Tests

- **Parsers:** pure functions (text in, model out) tested on real fixtures. Never invent an output: capture one.
- **Planner:** build a `DeviceState` from the fixtures, then call `hive_core::plan::build_plan` with a desired YAML. The most useful test: the current state written as YAML must give an empty plan.
- **Core without hardware:** the `mock` feature of `hive-core` provides `SimNetwork`, `SimDevice`, `MockSession` and `MockDriver`, to test execution behaviour (session drop, rollback) without a device.

## Reference

`crates/driver-iqengine`:

- `parse.rs`: parsers;
- `lib.rs`: building the neutral state, capabilities;
- `planner.rs`: neutral changes to IQ Engine commands.
