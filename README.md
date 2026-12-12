# tritou-anim

A GLB animation tool built for AI agents, written in Rust: it sets **pivots**, builds the **hierarchy** of parts
and creates **keyframed animation clips**, then writes an animated GLB that Bevy (and any glTF 2.0 reader) can load.

It complements [Forma](https://github.com/wrong-nebula/forma) (modelling) without depending on it: any GLB with
named parts works.

```
Forma (or other)  ──GLB with parts──▶  tritou-anim  ──animated GLB──▶  Bevy / Triton / three.js
                                        CLI · MCP · library
```

## Status: v0.2, verifiable rigid animation

| Done | Not yet |
|---|---|
| Pivots (bounding-box anchors or explicit point), without moving the geometry | Named sockets, clip presets (`spin`, `recoil`…) (v0.3) |
| Hierarchy (`parent`) without moving the parts | Rigid skeleton, then smooth weights, IK, VAT export |
| Clips: rotation / translation / scale, `linear` or `step`, looping, duration | Separate `.gltf` + `.bin` files, quantized or Draco meshes |
| Rotations split automatically: a full turn is 0 → 360, and keys turning several axes at once follow their Euler path | |
| **Preview**: PNG contact sheet of several instants of a clip, software rendering (no GPU) | |
| **Check**: parts that interpenetrate or sink below the ground during a clip | |
| Meshes shared by Forma (deduplicated wheels) handled | |
| Replayable operation script, embedded in the exported GLB | |
| A single scene root on export (a single `AnimationPlayer` in Bevy) | |
| Output validated by the Khronos validator (0 errors, 0 warnings) | |

## Installation

```sh
cargo install --git https://github.com/Tritounet1/tritou-anim --tag v0.2.1 --locked tritou_anim
# or, from a clone:
cargo install --path crates/tritou_anim
```

The binary is called `tritou-anim`.

## CLI

```sh
tritou-anim inspect model.glb            # parts, pivots, bounds, clips
tritou-anim inspect model.glb --json
tritou-anim apply model.glb -s script.json -o model_animated.glb
tritou-anim script model_animated.glb    # the embedded script, to replay on a new version of the model
tritou-anim render model_animated.glb --clip walk -o walk.png   # 6-frame contact sheet (--frames, --times 0,0.5)
tritou-anim render model.glb --azimuth -90 --elevation 0 -o front.png   # front view of a model facing +Z
tritou-anim check model_animated.glb --clip walk                # interpenetrations and parts below the ground
tritou-anim mcp                          # MCP server on stdio
```

Complete examples, on the test models (made with Forma):

* [`examples/scripts/walker_walk.json`](examples/scripts/walker_walk.json): robot `tests/fixtures/walker.glb`,
  clips `walk`, `wave` and `idle`;
* [`examples/scripts/rover_drive.json`](examples/scripts/rover_drive.json): 6-wheel rover
  `tests/fixtures/rover.glb`, clips `drive`, `turret_scan` and `fire`.

```sh
tritou-anim apply tests/fixtures/walker.glb -s examples/scripts/walker_walk.json -o walker.out.glb
tritou-anim render walker.out.glb --clip wave -o wave.png
```

## MCP

```sh
claude mcp add tritou-anim -- /path/to/tritou-anim mcp
```

| Tool | Purpose |
|---|---|
| `anim_open` | Opens a `.glb` and returns its parts and clips |
| `anim_inspect` | Parts (parent, children, pivot, world bounds, triangles, local transform) and clips |
| `anim_set_pivot` | Moves a part's pivot without moving its geometry |
| `anim_parent` | Attaches a part to another one (or to the root) without moving it |
| `anim_clip` | Creates or replaces a clip |
| `anim_remove_clip` | Deletes a clip |
| `anim_apply` | Several operations at once, all or nothing |
| `anim_preview` | PNG contact sheet of several instants of a clip (or of the rest pose), same camera for every frame |
| `anim_check` | Parts that interpenetrate more than at rest, or go below the ground, during a clip |
| `anim_export` | Writes the animated GLB (creating missing directories) and returns its absolute path |
| `anim_script` | The replayable script of the applied operations |

The server sends its instructions to the model on initialization (conventions, order of work): after each clip,
the model looks at the preview and runs the check before exporting.

## Preview camera

`azimuth` turns the camera around +Y: it looks from direction `(cos a, 0, -sin a)`. For a model that faces +Z
(Forma characters do): `-90` is the front view, `90` the back, `0` the side seen from +X (the character's left),
`180` the side seen from -X. The default, `-60`, is a three-quarter front view from the +X side. `elevation` is the
height angle: `0` level, `90` top view (default `25`).

## Collision check

`check` samples the clip (48 instants by default) and compares every pair of parts that move relative to each
other against the rest pose: an overlap already present at rest (a boot inside a leg) is ignored, only what the
animation adds is reported, beyond a tolerance of 1 % of the model size. The overlap test is coarse: a
separating-axis test on 15 axes only (world axes, each part's own axes and their cross products), which amounts to
comparing oriented bounding boxes, not convex hulls. Thin, diagonal or concave parts can therefore be reported
without touching: a reported pair is something to look at (preview at the reported time), not a proof. An intended slide (a barrel
recoiling into its mantlet) is reported too. The ground is the lowest point of the rest pose.

## Operations

A script is `{"ops": [...]}` (or the list itself). glTF conventions: **+Y up**, metres, right-handed.
Pivot points (`anchor`, `at`, `offset`) are in **world space**; clip key values are **local** to the part (see
below).

```jsonc
{ "op": "set_pivot", "part": "turret", "anchor": "bottom" }
{ "op": "set_pivot", "part": "door", "at": [1.2, 0.4, -0.9] }
{ "op": "set_pivot", "part": "leg_l", "anchor": "top", "offset": [0, -0.04, 0] }
{ "op": "parent", "part": "gun", "parent": "mantlet" }
{ "op": "parent", "part": "gun" }                       // back to the root
{ "op": "clip", "name": "turret_spin", "loop": true, "duration": 4,
  "tracks": [
    { "part": "turret", "channel": "rotation", "keys": [ { "t": 0, "v": [0, 0, 0] }, { "t": 4, "v": [0, 360, 0] } ] }
  ] }
{ "op": "remove_clip", "name": "turret_spin" }
```

* `anchor`: `center` (default), `bottom`, `top`, `min_x`, `max_x`, `min_y`, `max_y`, `min_z`, `max_z`:
  a point of the part's world bounding box (centre of the face for face anchors).
* Tracks: `channel` `rotation` | `translation` | `scale`, `interpolation` `linear` (default) | `step`,
  `mode` `relative` (default) | `absolute`.
* In `relative` mode, `v` is added to the rest pose: an offset for translation, a rotation applied after the rest
  rotation (XYZ Euler angles in degrees, around the part's own axes), a factor for scale.
  `[0, 0, 0]` is therefore the rest pose. In `absolute` mode, `v` is the part's local value.
* Translation keys are in the **parent's frame**, not in world space: under a rotated or scaled parent the offset
  turns and scales with it. They match world axes only for a part at the scene root, or whose ancestors have no
  rotation or scale (the usual case after `set_pivot` and `parent` on a Forma model, which only add translations).
* A looping clip must end the way it starts, otherwise the tool warns (the part would jump at each loop).
* Order of work: pivots and hierarchy **before** clips. Moving the pivot of a part that is already animated is
  refused, rather than silently breaking the clip.
* Every operation is atomic, and so is `apply` (all or nothing). Replaying a script on the file it produced
  changes nothing.

## In Bevy (0.20)

On export, an animated model with several roots is grouped under a `root` node: Bevy then creates **a single**
`AnimationPlayer` per model. Re-exporting an edited file reuses that node rather than nesting a new one. Looping is stored in `extras.loop` of each animation; the game decides whether to call
`repeat()`.

```rust
let gltf: Handle<Gltf> = assets.load("units/rover_animated.glb");
// once loaded:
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

Ready-made preview:

```sh
cargo run --release --manifest-path examples/bevy_preview/Cargo.toml -- path/model_animated.glb [--clip drive]
```

(a separate project, so that installing the CLI does not compile Bevy)

Space: pause, ← / →: previous / next clip, ↑ / ↓: zoom, O: orbit.
`--screenshot SECONDS:file.png` (repeatable) takes screenshots then quits.

## Development

```sh
cargo test          # core + CLI
cargo clippy --all-targets
```

`crates/tritou_anim_core` does no I/O (rendering happens in memory): it can be compiled to WASM. Triton
(forma-studio) uses the `tritou-anim` binary.

The models in `tests/fixtures/` are Forma scenes assembled the way forma-studio does it (one part per node, no
transform).

## License

At your option, [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE).
