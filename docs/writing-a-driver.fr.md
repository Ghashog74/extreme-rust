# Écrire un driver

[English](writing-a-driver.md) · **Français**

Un driver traduit le modèle neutre de `hive-core` vers la CLI d'un constructeur, et inversement. Le cœur ne connaît aucun constructeur : ajouter un modèle ou un constructeur ne touche ni `hive-core` ni `hive-transport`.

## Nouveau modèle d'un constructeur existant

La plupart du temps, il suffit de :

1. capturer les sorties réelles des commandes `show` du modèle dans `crates/driver-<vendor>/tests/fixtures/<modèle>-<firmware>/`, après en avoir retiré tout ce qui identifie (SSID, adresses MAC, clés) ;
2. faire passer les tests de parseurs sur ces fixtures (ajouter les variantes de format si besoin) ;
3. donner ses capabilities dans `capabilities()`, en fonction de `info.model` et `info.firmware` : bandes, largeur max, canaux autorisés, fonctions.

Une fonction non listée dans les capabilities est signalée à l'utilisateur comme non supportée : n'y mettez que ce qui a été vérifié.

## Nouveau constructeur

1. Copier `crates/driver-template` vers `crates/driver-<vendor>` et l'ajouter aux `members` du `Cargo.toml` racine.
2. Ajouter une feature dans `crates/hivectl/Cargo.toml` :

   ```toml
   [features]
   openwrt = ["dep:driver-openwrt"]

   [dependencies]
   driver-openwrt = { path = "../driver-openwrt", optional = true }
   ```

3. L'enregistrer dans `crates/hivectl/src/app.rs`, fonction `registry()` :

   ```rust
   #[cfg(feature = "openwrt")]
   r.register(Arc::new(driver_openwrt::OpenWrtDriver));
   ```

4. Compiler avec `cargo build -p hivectl --features iqengine,openwrt`.

## Les méthodes du trait `Driver`

| Méthode | Rôle |
|---|---|
| `id()` | Identifiant court et stable (`iqengine`, `openwrt`) : nom dans l'inventaire, nom de la feature, clé des extensions. |
| `cli_profile()` | Regex du prompt (dernière ligne de l'écran), motifs d'erreur, pager, confirmations, commandes d'initialisation. |
| `detect(session)` | Une commande peu coûteuse. Renvoie `Ok(None)` si la borne n'est pas de ce constructeur. Ne modifie jamais rien : tous les drivers compilés sont essayés tour à tour. |
| `capabilities(info)` | Ce que le modèle sait faire. |
| `read_state(session, info)` | État observé : la config dans le même `DeviceConfig` que l'état désiré, plus radios, clients et voisins. |
| `plan(input)` | Traduit chaque `Change` neutre de `input.changes` en `Step`s. |
| `apply(session, step)` | Par défaut : envoie les commandes dans l'ordre. À surcharger seulement si nécessaire. |
| `commit(session)` | Rend la config persistante (`save config`, `write memory`, `uci commit`…). |
| `discard(session)` | Optionnel : abandonne ce qui n'est pas sauvegardé (souvent un reboot). |
| `set_admin_password(...)` | Optionnel : utilisé par `device adopt`. Ne doit pas sauvegarder. |
| `collect_metrics(session, info)` | Radios, clients, voisins, agent cloud, uptime. |
| `backup(session)` | Config courante en texte, pour les sauvegardes horodatées. |
| `factory_defaults()` | Optionnel : identifiants usine, adresse de repli, préfixes MAC (découverte et adoption). |

## Le contrat d'une étape (`Step`)

Chaque étape porte :

- `commands` : les lignes CLI. Une commande qui contient un secret se construit avec `Command::secret(texte, affichage)` : seul `affichage` apparaît dans le plan, les journaux et les erreurs.
- `verify` : `Verify::ReadBack` (relit l'état et vérifie que les changements de l'étape ont disparu du diff), `Verify::Output` (regex sur la sortie d'une commande) ou `Verify::None`.
- `effect` : `None`, `ClientsDisconnect`, `RequiresReboot` ou `DropsSession { new_address }`.
- `rollback` : `Commands(...)` (commandes inverses), `DiscardUnsaved` (seul l'abandon des changements non sauvegardés défait l'étape) ou `None`.
- `phase` : l'ordre d'exécution. Les étapes sont triées par phase : `System`, `Security`, `Ssid`, `Radio`, `Hive`, `Cleanup`, `Routing`, `Management`.
- `changes` : les `Change` neutres réalisés par l'étape (ajoutés automatiquement par le template).

Règles vérifiées par `build_plan`, qui refuse un plan qui ne les respecte pas :

- au plus une étape `DropsSession`, en phase `Management`, en dernière position ;
- une commande `detached()` (envoyée sans attendre le prompt) n'existe que dans l'étape qui coupe la session, et c'est sa dernière commande.

Un changement que le driver ne sait pas traduire doit renvoyer `DriverError::Unsupported`, jamais être ignoré silencieusement.

## Spécificités d'un constructeur

Ce qui n'a pas d'équivalent neutre passe par les extensions typées :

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

Le driver IQ Engine range aussi ses détails observés (interfaces, profils radio, objets de sécurité) dans `DeviceState.extensions`, sous une autre clé (`iqengine-state`), pour que son planner y ait accès.

## Tests

- **Parseurs :** fonctions pures (texte en entrée, modèle en sortie) testées sur des fixtures réelles. Ne jamais inventer une sortie : demander une capture.
- **Planner :** construire un `DeviceState` à partir des fixtures, puis appeler `hive_core::plan::build_plan` avec un YAML désiré. Le test le plus utile : l'état actuel décrit en YAML doit donner un plan vide.
- **Cœur sans matériel :** la feature `mock` de `hive-core` fournit `SimNetwork`, `SimDevice`, `MockSession` et `MockDriver`, pour tester un comportement d'exécution (coupure de session, rollback) sans borne.

## Exemple de référence

`crates/driver-iqengine` :

- `parse.rs` : parseurs ;
- `lib.rs` : assemblage de l'état neutre et capabilities ;
- `planner.rs` : changements neutres vers commandes IQ Engine.
