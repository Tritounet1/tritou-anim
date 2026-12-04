# tritou-anim

Outil d'animation de modèles GLB pensé pour les agents IA, en Rust : il pose des **pivots**, construit la
**hiérarchie** des pièces et crée des **clips d'animation par images clés**, puis réécrit un GLB animé
lisible par Bevy (et par tout lecteur glTF 2.0).

Il complète [Forma](https://github.com/wrong-nebula/forma) (modélisation) sans en dépendre : n'importe quel
GLB à pièces nommées fonctionne.

```
Forma (ou autre)  ──GLB à pièces──▶  tritou-anim  ──GLB animé──▶  Bevy / Triton / three.js
                                      CLI · MCP · bibliothèque
```

## État : v0.2, animation rigide vérifiable

| Fait | Pas encore |
|---|---|
| Pivots (ancres de boîte englobante ou point explicite), sans déplacer la géométrie | Sockets nommés, clips types (`spin`, `recoil`…) (v0.3) |
| Hiérarchie (`parent`) sans déplacer les pièces | Squelette rigide, puis poids lissés, IK, export VAT |
| Clips : rotation / translation / échelle, `linear` ou `step`, boucle, durée | Fichiers `.gltf` + `.bin` séparés, maillages quantifiés ou Draco |
| Rotations > 180° découpées automatiquement (un tour complet = 0 → 360) | |
| **Aperçu** : planche PNG de plusieurs instants d'un clip, rendu logiciel (sans GPU) | |
| **Contrôle** : pièces qui s'interpénètrent ou passent sous le sol pendant un clip | |
| Maillages partagés par Forma (roues dédupliquées) gérés | |
| Script d'opérations rejouable, embarqué dans le GLB exporté | |
| Une seule racine de scène à l'export (un seul `AnimationPlayer` dans Bevy) | |
| Sortie validée par le validateur Khronos (0 erreur, 0 avertissement) | |

## Installation

```sh
cargo install --git https://github.com/Tritounet1/tritou-anim --tag v0.2.1 --locked tritou_anim
# ou, depuis un clone :
cargo install --path crates/tritou_anim
```

Le binaire s'appelle `tritou-anim`.

## CLI

```sh
tritou-anim inspect model.glb            # pièces, pivots, bornes, clips
tritou-anim inspect model.glb --json
tritou-anim apply model.glb -s script.json -o model_animated.glb
tritou-anim script model_animated.glb    # le script embarqué, à rejouer sur une nouvelle version du modèle
tritou-anim render model_animated.glb --clip walk -o walk.png   # planche de 6 images (--frames, --times 0,0.5)
tritou-anim check model_animated.glb --clip walk                # interpénétrations et passages sous le sol
tritou-anim mcp                          # serveur MCP sur stdio
```

Exemples complets, sur les modèles de test (faits avec Forma) :

* [`examples/scripts/walker_walk.json`](examples/scripts/walker_walk.json) : robot `tests/fixtures/walker.glb`,
  clips `walk`, `wave` et `idle` ;
* [`examples/scripts/rover_drive.json`](examples/scripts/rover_drive.json) : rover à 6 roues
  `tests/fixtures/rover.glb`, clips `drive`, `turret_scan` et `fire`.

```sh
tritou-anim apply tests/fixtures/walker.glb -s examples/scripts/walker_walk.json -o walker.out.glb
tritou-anim render walker.out.glb --clip wave -o wave.png
```

## MCP

```sh
claude mcp add tritou-anim -- /chemin/vers/tritou-anim mcp
```

| Outil | Rôle |
|---|---|
| `anim_open` | Ouvre un `.glb` et renvoie ses pièces et ses clips |
| `anim_inspect` | Pièces (parent, enfants, pivot, bornes monde, triangles, transform locale) et clips |
| `anim_set_pivot` | Déplace le pivot d'une pièce sans bouger sa géométrie |
| `anim_parent` | Attache une pièce à une autre (ou à la racine) sans la déplacer |
| `anim_clip` | Crée ou remplace un clip |
| `anim_remove_clip` | Supprime un clip |
| `anim_apply` | Plusieurs opérations d'un coup, tout ou rien |
| `anim_preview` | Planche PNG de plusieurs instants d'un clip (ou de la pose de repos), même caméra partout |
| `anim_check` | Pièces qui s'interpénètrent plus qu'au repos, ou passent sous le sol, pendant un clip |
| `anim_export` | Écrit le GLB animé |
| `anim_script` | Le script rejouable des opérations appliquées |

Le serveur transmet ses consignes au modèle à l'initialisation (conventions, ordre de travail) : après chaque
clip, il regarde l'aperçu et lance le contrôle avant d'exporter.

## Contrôle des collisions

`check` échantillonne le clip (48 instants par défaut) et compare chaque paire de pièces qui bougent l'une par
rapport à l'autre avec la pose de repos : un chevauchement déjà présent au repos (une botte dans une jambe) est
ignoré, seul ce que l'animation ajoute est signalé, au-delà d'une tolérance de 1 % de la taille du modèle. Les pièces
sont traitées comme leur enveloppe convexe : une paire signalée est à regarder (aperçu à l'instant indiqué), pas une
preuve. Une glissière voulue (canon qui recule dans son masque) est signalée elle aussi. Le sol est le point le plus
bas de la pose de repos.

## Opérations

Un script est `{"ops": [...]}` (ou directement la liste). Toutes les coordonnées sont en **monde**, glTF :
**+Y en haut**, mètres, repère direct.

```jsonc
{ "op": "set_pivot", "part": "turret", "anchor": "bottom" }
{ "op": "set_pivot", "part": "door", "at": [1.2, 0.4, -0.9] }
{ "op": "set_pivot", "part": "leg_l", "anchor": "top", "offset": [0, -0.04, 0] }
{ "op": "parent", "part": "gun", "parent": "mantlet" }
{ "op": "parent", "part": "gun" }                       // retour à la racine
{ "op": "clip", "name": "turret_spin", "loop": true, "duration": 4,
  "tracks": [
    { "part": "turret", "channel": "rotation", "keys": [ { "t": 0, "v": [0, 0, 0] }, { "t": 4, "v": [0, 360, 0] } ] }
  ] }
{ "op": "remove_clip", "name": "turret_spin" }
```

* `anchor` : `center` (défaut), `bottom`, `top`, `min_x`, `max_x`, `min_y`, `max_y`, `min_z`, `max_z` :
  point de la boîte englobante monde de la pièce (centre de la face pour les ancres de face).
* Pistes : `channel` `rotation` | `translation` | `scale`, `interpolation` `linear` (défaut) | `step`,
  `mode` `relative` (défaut) | `absolute`.
* `v` en mode `relative` s'ajoute à la pose de repos : décalage en translation, rotation appliquée après celle
  de repos (angles d'Euler XYZ en degrés, autour des axes propres de la pièce), facteur en échelle.
  `[0, 0, 0]` est donc la pose de repos.
* Un clip qui boucle doit finir comme il commence, sinon l'outil prévient (la pièce sauterait à chaque tour).
* Ordre de travail : pivots et hiérarchie **avant** les clips. Déplacer le pivot d'une pièce déjà animée est
  refusé, plutôt que de casser le clip en silence.
* Chaque opération est atomique, `apply` aussi (tout ou rien). Rejouer un script sur le fichier qu'il a produit
  ne change rien.

## Dans Bevy (0.20)

À l'export, un modèle animé à plusieurs racines est regroupé sous un nœud `root` : Bevy crée alors **un seul**
`AnimationPlayer` par modèle. La boucle est indiquée dans `extras.loop` de chaque animation ; c'est le jeu qui
choisit `repeat()`.

```rust
let gltf: Handle<Gltf> = assets.load("units/rover_animated.glb");
// une fois chargé :
let drive = gltf.named_animations["drive"].clone();
let (graph, node) = AnimationGraph::from_clip(drive);
let graph_handle = graphs.add(graph);
commands.spawn(WorldAssetRoot(gltf.default_scene.clone().unwrap())).observe(
    move |ready: On<WorldInstanceReady>, children: Query<&Children>, mut players: Query<&mut AnimationPlayer>, mut commands: Commands| {
        for e in children.iter_descendants(ready.entity) {
            if let Ok(mut player) = players.get_mut(e) {
                player.play(node).repeat();
                commands.entity(e).insert(AnimationGraphHandle(graph_handle.clone()));
            }
        }
    },
);
```

Aperçu prêt à l'emploi :

```sh
cargo run --release --manifest-path examples/bevy_preview/Cargo.toml -- chemin/model_animated.glb [--clip drive]
```

(projet séparé, pour que l'installation du CLI ne compile pas Bevy)

Espace : pause, ← / → : clip précédent / suivant, ↑ / ↓ : zoom, O : orbite.
`--screenshot SECONDES:fichier.png` (répétable) prend des captures puis quitte.

## Développement

```sh
cargo test          # cœur + CLI
cargo clippy --all-targets
```

`crates/tritou_anim_core` ne fait aucune entrée/sortie (le rendu se fait en mémoire) : il peut être compilé en
WASM. Triton (forma-studio) utilise le binaire `tritou-anim`.

Les modèles de `tests/fixtures/` sont des scènes Forma assemblées comme le fait forma-studio (une pièce par nœud,
sans transformation).

## Licence

Au choix, [MIT](LICENSE-MIT) ou [Apache 2.0](LICENSE-APACHE).
