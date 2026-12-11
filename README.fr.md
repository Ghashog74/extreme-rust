# hivectl

[English](README.md) · **Français**

Gestion de points d'accès Wi-Fi sans cloud, par SSH. Premier driver : Extreme Networks / Aerohive sous IQ Engine (validé sur AP305C, IQ Engine 10.8r7).

L'état voulu est décrit en YAML, `hivectl plan` montre ce qui changerait, `hivectl apply` applique, vérifie puis sauvegarde. Rien ne passe par un cloud constructeur.

## Téléchargement

Les exécutables Windows (x64) sont publiés dans les [releases](https://github.com/Ghashog74/extreme-rust/releases) :

- `hivectl-gui.exe` : l'application de bureau. Elle utilise WebView2, déjà présent sur Windows 10 et 11 à jour.
- `hivectl.exe` : la ligne de commande (CLI, TUI de monitoring, exporteur Prometheus).

Les deux sont autonomes, sans installation. Les sommes SHA-256 sont dans `SHA256SUMS.txt`.

## Organisation

| Crate | Rôle |
|---|---|
| `hive-core` | Modèle neutre, trait `Driver`, diff, plans, exécuteur, couches de config, inventaire, plan de canaux, alertes, registre des drivers. Aucune dépendance SSH ni constructeur. |
| `hive-transport` | SSH (russh) : algorithmes configurables, PTY, prompt, pagination, confirmations, motifs d'erreur, clé hôte épinglée. |
| `driver-iqengine` | Driver IQ Engine. Parseurs testés sur des sorties réelles (`tests/fixtures/`). |
| `driver-template` | Squelette commenté pour un nouveau constructeur. |
| `hivectl` | Bibliothèque des opérations (partagée), CLI, TUI de monitoring, exporteur Prometheus. |
| `hivectl-gui` | Application de bureau (Tauri 2) au-dessus des mêmes opérations. |

## Compilation

Rust 1.88 ou plus récent.

```sh
cargo install --path crates/hivectl                     # drivers par défaut (iqengine)
cargo install --path crates/hivectl --features iqengine # liste explicite des drivers
```

Chaque driver est une feature Cargo de `hivectl` : seuls les drivers compilés sont proposés à la détection.

## Application de bureau

```sh
cargo build --release -p hivectl-gui
target/release/hivectl-gui.exe
```

Elle utilise le même dossier de travail que la CLI (`inventory.yaml`, `config/`, `backups/`) : le dossier courant s'il contient un inventaire, sinon celui choisi dans Réglages (par défaut `Documents/hivectl`, ou la variable `HIVECTL_HOME`).

Pages :

- **Vue d'ensemble :** bornes, clients par bande, graphique des clients dans le temps, alertes.
- **Bornes :** inventaire, groupes et tags, état détaillé d'une borne.
- **Configuration :** éditeur des couches YAML, validation à l'enregistrement, config effective d'une borne.
- **Appliquer :** plan détaillé avec les commandes exactes, confirmation, résultat étape par étape.
- **Canaux :** occupation du spectre, plan proposé, écriture dans la config.
- **Sauvegardes :** sauvegarde, lecture et comparaison de deux versions.
- **Découverte :** scan, ajout, adoption d'une borne en configuration usine.
- **Console :** commande brute en parallèle sur plusieurs bornes.
- **Réglages :** dossier de travail, intervalle de collecte, secrets du trousseau.

Les polices IBM Plex Sans et Plex Mono sont embarquées (licence OFL, `crates/hivectl-gui/ui/fonts/OFL.txt`).

## Secrets

Aucun mot de passe en clair dans les fichiers : un YAML qui contient une chaîne à la place d'une référence est refusé.

```yaml
password: { keyring: admin }    # trousseau système (Gestionnaire d'identification Windows, Keychain, Secret Service)
password: { env: HIVE_ADMIN }   # variable d'environnement
```

```sh
hivectl secret set admin         # mot de passe SSH des bornes
hivectl secret set hive          # mot de passe du hive
hivectl secret set wifi-maison   # passphrase WPA2
```

Les commandes qui portent un secret sont masquées dans les plans, les journaux et les messages d'erreur.

## Inventaire

`inventory.yaml` (option `--inventory`, ou variable `HIVECTL_INVENTORY`). Exemple complet : [examples/inventory.yaml](examples/inventory.yaml).

```sh
hivectl device add 192.168.1.251 --tag site=maison --tag role=etage
hivectl device add 192.168.1.252 --tag site=maison --tag role=etage --driver iqengine
hivectl device list
hivectl device show AP305C-01        # état en direct : radios, SSID, clients, voisins
hivectl device remove AP305C-02
```

`device add` se connecte, détecte le modèle et le firmware, choisit le driver et épingle l'empreinte de la clé SSH. Le nom par défaut est le hostname de la borne. Une borne qui change de clé hôte est refusée.

Groupes : une borne appartient à un groupe si elle le liste dans `groups:` ou si ses tags correspondent au `match:` du groupe.

Cibles, utilisables avec `--target` : `all`, `group:etages`, `device:AP305C-01`, `tag:site=maison`, ou plusieurs séparées par des virgules.

## Configuration en couches

Répertoire `config/` (option `--config`). Exemple : [examples/config](examples/config).

```text
config/global.yaml            toutes les bornes
config/groups/<groupe>.yaml   bornes du groupe
config/devices/<nom>.yaml     une borne
```

Ordre de fusion, du moins prioritaire au plus prioritaire : `global`, puis les groupes par `priority` croissante (puis par nom), puis le fichier de la borne. Les maps sont fusionnées clé par clé, les autres valeurs (nombres, chaînes, listes) remplacent la valeur héritée, et `null` supprime une valeur héritée.

Une clé inconnue est une erreur, pour qu'une faute de frappe ne passe jamais inaperçue.

Ajouter une borne revient à une entrée d'inventaire, plus éventuellement un fichier `config/devices/<nom>.yaml`.

## Plan et application

```sh
hivectl plan                          # lecture seule, toutes les bornes
hivectl plan --target group:etages --json
hivectl apply                         # affiche le plan, demande confirmation
hivectl apply --yes --parallel 2      # sans question, deux bornes à la fois
hivectl apply --no-commit             # appliqué à chaud, perdu au prochain reboot
```

Pour chaque borne : lecture de l'état, contrôle des capabilities, diff, plan, puis pour chaque étape application, vérification et, en cas d'échec, rollback. La sauvegarde (`save config` sur IQ Engine) n'a lieu qu'à la fin, si tout a été vérifié.

- **Ce que la borne ne sait pas faire** apparaît dans une section `UNSUPPORTED` du plan, et `apply` refuse de continuer sans `--allow-unsupported`.
- **Changement d'IP de management :** c'est toujours la dernière étape. La commande est envoyée sans attendre de réponse, puis hivectl se reconnecte sur la nouvelle adresse avec la même clé hôte, vérifie, sauvegarde et met à jour l'inventaire. Si la borne ne répond pas sur la nouvelle adresse, rien n'est sauvegardé et un redémarrage la ramène à l'ancienne configuration.
- **Passphrases :** IQ Engine les affiche masquées (`***`), hivectl ne peut donc pas savoir si elles ont changé. Le plan le signale, et `--force-secrets` les pousse quand même.
- **Renommer un SSID :** IQ Engine ne sait pas le faire. On déclare le nouveau avec `replaces: AncienNom` ; hivectl crée le nouveau puis supprime l'ancien.

## Provisioning d'une borne neuve

```sh
hivectl discover 192.168.1.0/24 --try-factory
hivectl device adopt 192.168.1.37 --name AP305C-03 --tag site=maison --tag role=etage
```

`discover` cherche le port 22 ouvert, lit la table ARP pour reconnaître les préfixes MAC des constructeurs et, avec `--try-factory`, essaie les identifiants usine des drivers compilés.

`adopt` se connecte avec les identifiants usine et vérifie que la borne est en configuration usine (sinon `--force`). Il remplace ensuite le mot de passe admin par celui de l'inventaire, contrôle ce nouveau mot de passe par une seconde connexion, puis seulement sauvegarde. Enfin il ajoute la borne à l'inventaire et applique sa configuration en couches, IP de management comprise.

Une borne IQ Engine réinitialisée sans serveur DHCP prend 192.168.1.1/16, l'adresse de la passerelle de ce réseau : il vaut mieux la provisionner sur un réseau où un DHCP répond.

## Plan de canaux

```sh
hivectl channels                  # 1/6/11 et blocs 80 MHz sans DFS
hivectl channels --dfs            # autorise les canaux DFS (hors radar météo 120-128)
hivectl channels --dfs --write    # écrit le résultat dans config/devices/<nom>.yaml
```

Le calcul se fait à partir des capabilities enregistrées par `device add`, sans connexion. Quand il y a plus de bornes que de blocs libres, le partage est signalé.

## Commandes en parallèle et sauvegardes

```sh
hivectl exec --target all "show station"
hivectl backup save                  # backups/<borne>/<horodatage>.conf
hivectl backup list AP305C-01
hivectl backup diff backups/AP305C-01/20261203-200000.conf backups/AP305C-01/20261204-090000.conf
```

## Monitoring

```sh
hivectl monitor                      # TUI : bornes, clients par bande, radios, voisins, alertes
hivectl alerts                       # une collecte, code de sortie 2 s'il y a des alertes
hivectl exporter --listen 0.0.0.0:9810
```

Alertes : client 5 GHz associé en 2,4 GHz (client déjà vu en 5 GHz), chevauchement de canaux entre bornes, agent cloud (CAPWAP) réactivé, borne injoignable.

Séries Prometheus : `hive_up`, `hive_uptime_seconds`, `hive_cloud_enabled`, `hive_radio_channel`, `hive_radio_channel_width_mhz`, `hive_radio_tx_power_dbm`, `hive_radio_noise_floor_dbm`, `hive_radio_utilization_percent`, `hive_clients`, `hive_client_rssi_dbm`, `hive_client_snr_db`, `hive_client_tx_rate_mbps`, `hive_client_rx_rate_mbps`, `hive_neighbors`, `hive_alert`.

```yaml
# prometheus.yml
scrape_configs:
  - job_name: hivectl
    static_configs: [{ targets: ["127.0.0.1:9810"] }]
```

## SSH

Algorithmes par défaut, du plus au moins préféré : KEX modernes puis `diffie-hellman-group14-sha1`, clés hôte `ssh-ed25519` à `ssh-rsa`, chiffrements GCM/ChaCha puis `aes*-ctr`, MAC `hmac-sha2-*` puis `hmac-sha1`. On peut les restreindre dans l'inventaire, globalement ou par borne :

```yaml
defaults:
  ssh:
    mac: [hmac-sha1]
    cipher: [aes256-ctr, aes128-ctr]
```

Sur IQ Engine 10.8r7 (OpenSSH 10.0 côté borne), la négociation observée est `mlkem768x25519-sha256`, `rsa-sha2-512`, `aes256-ctr`, `hmac-sha1`.

`hivectl probe <ip> -c "show version"` se connecte hors inventaire et affiche l'empreinte de la clé, utile pour diagnostiquer. `--peek "<cmd>"` envoie une commande et montre l'écran brut pendant 5 s sans rien répondre, puis Ctrl-C : pratique pour découvrir une demande de confirmation.

Journaux : `HIVECTL_LOG=info` (ou `debug`, `hive_transport=trace`).

## Ajouter un constructeur ou un modèle

Voir [docs/writing-a-driver.fr.md](docs/writing-a-driver.fr.md).

## Tests

```sh
cargo test --workspace
```

- `hive-core` : modèle, diff, couches, inventaire, plan de canaux, alertes. L'exécuteur est testé sur des bornes simulées (`--features mock`), y compris la coupure de session au changement d'IP, la borne injoignable après ce changement et le rollback après une vérification ratée.
- `driver-iqengine` : parseurs et plans sur des sorties réelles d'AP305C (SSID et adresses MAC anonymisés). L'état observé, décrit en YAML, doit produire un plan vide.

## Licence

Au choix, [MIT](LICENSE-MIT) ou [Apache 2.0](LICENSE-APACHE). Les polices IBM Plex sont sous licence OFL 1.1.
