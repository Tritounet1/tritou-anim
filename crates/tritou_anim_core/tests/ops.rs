use serde_json::json;
use tritou_anim_core::{Document, Op, parse_script};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/../../tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).expect("fixture")
}

fn walker() -> Document {
    Document::from_glb(&fixture("walker.glb")).expect("load")
}

fn op(value: serde_json::Value) -> Op {
    serde_json::from_value(value).expect("op")
}

fn part<'a>(doc: &'a tritou_anim_core::Inspection, name: &str) -> &'a tritou_anim_core::PartInfo {
    doc.parts.iter().find(|p| p.name == name).expect("part")
}

fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 2e-4)
}

fn shared_mesh_glb() -> Vec<u8> {
    let positions: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let bin: Vec<u8> = positions.iter().flat_map(|v| v.to_le_bytes()).collect();
    let json = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [
            { "name": "wheel_1", "mesh": 0 },
            { "name": "wheel_2", "mesh": 0, "translation": [3.0, 0.0, 0.0], "scale": [2.0, 1.0, 1.0] }
        ],
        "meshes": [{ "name": "wheel", "primitives": [{ "attributes": { "POSITION": 0 } }] }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] }],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
        "buffers": [{ "byteLength": 36 }]
    });
    glb_from(&json, &bin)
}

fn glb_from(json: &serde_json::Value, bin: &[u8]) -> Vec<u8> {
    let mut text = serde_json::to_vec(json).unwrap();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    let total = 12 + 8 + text.len() + 8 + bin.len();
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(bin);
    out
}

fn validate(bytes: &[u8]) -> gltf::Gltf {
    let doc = Document::from_glb(bytes).expect("reload");
    let json_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let root: serde_json::Value = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
    for (key, value) in root.as_object().unwrap() {
        assert!(
            !value.as_array().is_some_and(Vec::is_empty),
            "empty top-level array {key}"
        );
    }
    drop(doc);
    gltf::Gltf::from_slice(bytes).expect("output must be a valid glTF")
}

#[test]
fn round_trip_keeps_geometry() {
    let doc = walker();
    let before = doc.inspect();
    let out = doc.to_glb();
    validate(&out);
    let after = Document::from_glb(&out).unwrap().inspect();
    assert_eq!(before.parts.len(), 13);
    for p in &before.parts {
        let q = part(&after, &p.name);
        assert!(close(
            p.bounds.as_ref().unwrap().min,
            q.bounds.as_ref().unwrap().min
        ));
        assert_eq!(p.triangles, q.triangles);
    }
}

#[test]
fn set_pivot_moves_origin_without_moving_geometry() {
    let mut doc = walker();
    let before = doc.inspect();
    let arm = part(&before, "arm_r").bounds.clone().unwrap();
    doc.apply(op(
        json!({ "op": "set_pivot", "part": "arm_r", "anchor": "top" }),
    ))
    .unwrap();
    let after = Document::from_glb(&doc.to_glb()).unwrap().inspect();
    let p = part(&after, "arm_r");
    assert!(close(p.bounds.as_ref().unwrap().min, arm.min));
    assert!(close(p.bounds.as_ref().unwrap().max, arm.max));
    assert!(close(p.pivot, [arm.center[0], arm.max[1], arm.center[2]]));
}

#[test]
fn set_pivot_on_a_shared_mesh_leaves_the_other_instance_alone() {
    let mut doc = Document::from_glb(&shared_mesh_glb()).unwrap();
    let before = doc.inspect();
    doc.apply(op(
        json!({ "op": "set_pivot", "part": "wheel_2", "at": [4.0, 0.5, 0.0] }),
    ))
    .unwrap();
    let out = doc.to_glb();
    let gltf = validate(&out);
    assert_eq!(gltf.meshes().count(), 2);
    let after = Document::from_glb(&out).unwrap().inspect();
    for name in ["wheel_1", "wheel_2"] {
        let (b, a) = (
            part(&before, name).bounds.clone().unwrap(),
            part(&after, name).bounds.clone().unwrap(),
        );
        assert!(close(b.min, a.min) && close(b.max, a.max), "{name} moved");
    }
    assert!(close(part(&after, "wheel_2").pivot, [4.0, 0.5, 0.0]));
    assert_eq!(part(&after, "wheel_2").local.scale, [2.0, 1.0, 1.0]);
}

#[test]
fn parent_keeps_world_placement_and_pivot_of_parent_keeps_children() {
    let mut doc = walker();
    let before = doc.inspect();
    doc.apply_all(vec![
        op(json!({ "op": "set_pivot", "part": "arm_r", "anchor": "top" })),
        op(json!({ "op": "parent", "part": "hand_r", "parent": "arm_r" })),
        op(json!({ "op": "set_pivot", "part": "arm_r", "anchor": "top", "offset": [0.0, -0.02, 0.0] })),
    ])
    .unwrap();
    let after = doc.inspect();
    let w = part(&after, "hand_r");
    assert_eq!(w.parent.as_deref(), Some("arm_r"));
    assert!(
        part(&after, "arm_r")
            .children
            .contains(&"hand_r".to_string())
    );
    let (b, a) = (
        part(&before, "hand_r").bounds.clone().unwrap(),
        w.bounds.clone().unwrap(),
    );
    assert!(close(b.min, a.min) && close(b.max, a.max));
    validate(&doc.to_glb());
}

/// Scene 0 shows `a` and `b`, scene 1 shows `b` and `c`; `d` is a child of `b`.
fn two_scenes_glb() -> Vec<u8> {
    let positions: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let bin: Vec<u8> = positions.iter().flat_map(|v| v.to_le_bytes()).collect();
    glb_from(
        &json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0, 1] }, { "nodes": [1, 2] }],
            "nodes": [
                { "name": "a", "mesh": 0 },
                { "name": "b", "mesh": 0, "children": [3], "translation": [2.0, 0.0, 0.0] },
                { "name": "c", "mesh": 0, "translation": [4.0, 0.0, 0.0] },
                { "name": "d", "mesh": 0, "translation": [0.0, 1.0, 0.0] }
            ],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
            "buffers": [{ "byteLength": 36 }]
        }),
        &bin,
    )
}

fn scene_roots(doc: &Document) -> Vec<Vec<String>> {
    validate(&doc.to_glb())
        .scenes()
        .map(|s| {
            let mut names: Vec<String> = s.nodes().map(|n| n.name().unwrap().to_string()).collect();
            names.sort();
            names
        })
        .collect()
}

#[test]
fn moving_a_part_to_the_root_keeps_it_in_its_own_scenes() {
    let mut doc = Document::from_glb(&two_scenes_glb()).unwrap();
    // `c` is already a root of scene 1: nothing to do, it must not jump to scene 0.
    doc.apply(op(json!({ "op": "parent", "part": "c" })))
        .unwrap();
    assert_eq!(scene_roots(&doc), [vec!["a", "b"], vec!["b", "c"]]);
    // `d` is shown in both scenes through `b`: as a root it must stay in both.
    doc.apply(op(json!({ "op": "parent", "part": "d" })))
        .unwrap();
    assert_eq!(
        scene_roots(&doc),
        [vec!["a", "b", "d"], vec!["b", "c", "d"]]
    );
    assert!(close(part(&doc.inspect(), "d").pivot, [2.0, 1.0, 0.0]));
    // `c` under `b`, then back to the root: it is shown in b's scenes.
    doc.apply(op(json!({ "op": "parent", "part": "c", "parent": "b" })))
        .unwrap();
    assert_eq!(scene_roots(&doc), [vec!["a", "b", "d"], vec!["b", "d"]]);
    doc.apply(op(json!({ "op": "parent", "part": "c" })))
        .unwrap();
    assert_eq!(
        scene_roots(&doc),
        [vec!["a", "b", "c", "d"], vec!["b", "c", "d"]]
    );
}

#[test]
fn parent_refuses_cycles() {
    let mut doc = walker();
    doc.apply(op(
        json!({ "op": "parent", "part": "hand_r", "parent": "arm_r" }),
    ))
    .unwrap();
    let err = doc
        .apply(op(
            json!({ "op": "parent", "part": "arm_r", "parent": "hand_r" }),
        ))
        .unwrap_err();
    assert!(err.to_string().contains("cycle"), "{err}");
}

#[test]
fn spin_clip_is_subdivided_and_loops_cleanly() {
    let mut doc = walker();
    let warnings = doc
        .apply(op(json!({
            "op": "clip", "name": "spin", "loop": true,
            "tracks": [{ "part": "antenna", "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 4, "v": [0, 360, 0] }] }]
        })))
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let out = doc.to_glb();
    let gltf = validate(&out);
    let anim = gltf.animations().next().unwrap();
    assert_eq!(anim.name(), Some("spin"));
    let blob = gltf.blob.clone().unwrap();
    let channel = anim.channels().next().unwrap();
    let reader = channel.reader(|_| Some(&blob));
    let times: Vec<f32> = reader.read_inputs().unwrap().collect();
    assert_eq!(times, vec![0.0, 1.0, 2.0, 3.0, 4.0]);
    let clip = &Document::from_glb(&out).unwrap().inspect().clips[0];
    assert!(clip.looping);
    assert!((clip.duration - 4.0).abs() < 1e-6);
}

/// Largest angle (degrees) between the exported, slerped rotation and the XYZ Euler path from
/// `from` to `to` over one second.
fn euler_path_deviation(from: [f64; 3], to: [f64; 3]) -> f64 {
    use glam::{DQuat, EulerRot};
    let euler = |v: [f64; 3]| {
        DQuat::from_euler(
            EulerRot::XYZ,
            v[0].to_radians(),
            v[1].to_radians(),
            v[2].to_radians(),
        )
    };
    let mut doc = walker();
    doc.apply(op(json!({
        "op": "clip", "name": "turn",
        "tracks": [{ "part": "head", "channel": "rotation", "keys": [{ "t": 0, "v": from }, { "t": 1, "v": to }] }]
    })))
    .unwrap();
    let gltf = validate(&doc.to_glb());
    let blob = gltf.blob.clone().unwrap();
    let channel = gltf.animations().next().unwrap().channels().next().unwrap();
    let reader = channel.reader(|_| Some(&blob));
    let times: Vec<f64> = reader.read_inputs().unwrap().map(f64::from).collect();
    let quats: Vec<DQuat> = match reader.read_outputs().unwrap() {
        gltf::animation::util::ReadOutputs::Rotations(r) => r
            .into_f32()
            .map(|q| DQuat::from_xyzw(q[0] as f64, q[1] as f64, q[2] as f64, q[3] as f64))
            .collect(),
        _ => panic!("rotations expected"),
    };
    let rest = euler([0.0; 3]);
    (0..=200)
        .map(|i| {
            let t = i as f64 / 200.0;
            let k = times.partition_point(|&x| x <= t).clamp(1, times.len() - 1) - 1;
            let f = ((t - times[k]) / (times[k + 1] - times[k])).clamp(0.0, 1.0);
            let played = quats[k].slerp(quats[k + 1], f);
            let wanted = rest * euler([0, 1, 2].map(|c| from[c] + (to[c] - from[c]) * t));
            played.angle_between(wanted).to_degrees()
        })
        .fold(0.0, f64::max)
}

#[test]
fn combined_rotations_follow_their_euler_path() {
    for (from, to) in [
        ([0.0, 0.0, 0.0], [90.0, 90.0, 0.0]),
        ([0.0, 0.0, 0.0], [90.0, 90.0, 90.0]),
        ([0.0, 0.0, 0.0], [45.0, 45.0, 0.0]),
        ([10.0, -30.0, 0.0], [180.0, 60.0, 20.0]),
        ([0.0, 0.0, 0.0], [0.0, 360.0, 0.0]),
    ] {
        let deviation = euler_path_deviation(from, to);
        assert!(
            deviation < 1.5,
            "{from:?} -> {to:?} strays {deviation:.2} degrees from its Euler path"
        );
    }
}

#[test]
fn loop_with_a_jump_warns_and_duration_adds_a_hold_key() {
    let mut doc = walker();
    let warnings = doc
        .apply(op(json!({
            "op": "clip", "name": "lift", "loop": true, "duration": 2.0,
            "tracks": [{ "part": "hand_r", "channel": "translation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 0.1, 0] }] }]
        })))
        .unwrap();
    assert_eq!(warnings.len(), 1);
    let clip = &doc.inspect().clips[0];
    assert_eq!(clip.tracks[0].keys, 3);
    assert!((clip.duration - 2.0).abs() < 1e-6);
}

#[test]
fn relative_translation_is_added_to_the_rest_pose() {
    let mut doc = Document::from_glb(&shared_mesh_glb()).unwrap();
    doc.apply(op(json!({
        "op": "clip", "name": "bounce",
        "tracks": [{ "part": "wheel_2", "channel": "translation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 1, 0] }] }]
    })))
    .unwrap();
    let out = doc.to_glb();
    let gltf = validate(&out);
    let blob = gltf.blob.clone().unwrap();
    let anim = gltf.animations().next().unwrap();
    let channel = anim.channels().next().unwrap();
    let values: Vec<[f32; 3]> = match channel.reader(|_| Some(&blob)).read_outputs().unwrap() {
        gltf::animation::util::ReadOutputs::Translations(t) => t.collect(),
        _ => panic!("translations expected"),
    };
    assert_eq!(values, vec![[3.0, 0.0, 0.0], [3.0, 1.0, 0.0]]);
}

#[test]
fn relative_translation_is_in_the_parent_frame() {
    let mut doc = Document::from_glb(&shared_mesh_glb()).unwrap();
    doc.apply_all(vec![
        op(json!({ "op": "parent", "part": "wheel_1", "parent": "wheel_2" })),
        op(json!({
            "op": "clip", "name": "slide",
            "tracks": [{ "part": "wheel_1", "channel": "translation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [1, 0, 0] }] }]
        })),
    ])
    .unwrap();
    // wheel_2 is at x = 3 with scale x 2: wheel_1 (world x = 0) sits at local x = -1.5 ...
    let rest = part(&doc.inspect(), "wheel_1").local.translation;
    assert!(close(rest, [-1.5, 0.0, 0.0]), "{rest:?}");
    let gltf = validate(&doc.to_glb());
    let blob = gltf.blob.clone().unwrap();
    let channel = gltf.animations().next().unwrap().channels().next().unwrap();
    let values: Vec<[f32; 3]> = match channel.reader(|_| Some(&blob)).read_outputs().unwrap() {
        gltf::animation::util::ReadOutputs::Translations(t) => t.collect(),
        _ => panic!("translations expected"),
    };
    // ... and the key [1, 0, 0] is added in that scaled frame: 2 m in world space, not 1 m.
    assert_eq!(values, vec![[-1.5, 0.0, 0.0], [-0.5, 0.0, 0.0]]);
}

#[test]
fn animated_parts_cannot_get_a_new_pivot() {
    let mut doc = walker();
    doc.apply(op(json!({
        "op": "clip", "name": "nod",
        "tracks": [{ "part": "head", "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 0, 20] }] }]
    })))
    .unwrap();
    let err = doc
        .apply(op(
            json!({ "op": "set_pivot", "part": "head", "anchor": "bottom" }),
        ))
        .unwrap_err();
    assert!(err.to_string().contains("nod"), "{err}");
}

#[test]
fn errors_are_helpful() {
    let mut doc = walker();
    let err = doc
        .apply(op(json!({ "op": "set_pivot", "part": "turret" })))
        .unwrap_err()
        .to_string();
    assert!(err.contains("arm_l") && err.contains("hand_r"), "{err}");
    let err = doc
        .apply(op(json!({
            "op": "clip", "name": "x",
            "tracks": [
                { "part": "head", "channel": "rotation", "keys": [{ "t": 1, "v": [0, 0, 0] }] },
                { "part": "head", "channel": "rotation", "keys": [{ "t": 1, "v": [0, 0, 0] }] }
            ]
        })))
        .unwrap_err()
        .to_string();
    assert!(err.contains("twice"), "{err}");
    let typo = serde_json::from_value::<Op>(
        json!({ "op": "set_pivot", "part": "head", "pivot": [0, 0, 0] }),
    );
    assert!(typo.is_err());
}

#[test]
fn failed_batch_applies_nothing() {
    let mut doc = walker();
    let err = doc.apply_all(vec![
        op(json!({ "op": "set_pivot", "part": "arm_r", "anchor": "top" })),
        op(json!({ "op": "parent", "part": "nope", "parent": "arm_r" })),
    ]);
    assert!(err.is_err());
    assert!(doc.ops().is_empty());
    assert_eq!(
        doc.inspect()
            .parts
            .iter()
            .find(|p| p.name == "arm_r")
            .unwrap()
            .pivot,
        [0.0, 0.0, 0.0]
    );
}

#[test]
fn embedded_script_replays_to_the_same_result() {
    let mut doc = walker();
    let script = r#"{ "ops": [
        { "op": "set_pivot", "part": "arm_r", "anchor": "top" },
        { "op": "parent", "part": "hand_r", "parent": "arm_r" },
        { "op": "clip", "name": "aim", "loop": true, "tracks": [
            { "part": "arm_r", "channel": "rotation", "keys": [ { "t": 0, "v": [0, 0, 0] }, { "t": 0.5, "v": [0, 0, -15] }, { "t": 1, "v": [0, 0, 0] } ] }
        ] }
    ] }"#;
    doc.apply_all(parse_script(script).unwrap()).unwrap();
    let out = doc.to_glb();
    let saved = Document::from_glb(&out).unwrap();
    assert_eq!(saved.ops().len(), 3);
    let mut replay = walker();
    replay.apply_all(saved.ops().to_vec()).unwrap();
    let replay = Document::from_glb(&replay.to_glb()).unwrap();
    let mut again = saved.clone();
    again.apply_all(saved.ops().to_vec()).unwrap();
    let again = Document::from_glb(&again.to_glb()).unwrap();
    let a = serde_json::to_value(replay.inspect()).unwrap();
    let b = serde_json::to_value(saved.inspect()).unwrap();
    let c = serde_json::to_value(again.inspect()).unwrap();
    assert_eq!(a, b);
    assert_eq!(b, c);
}

#[test]
fn replacing_a_clip_does_not_grow_the_file() {
    let mut doc = walker();
    let clip = |deg: i32| {
        op(json!({
            "op": "clip", "name": "nod",
            "tracks": [{ "part": "head", "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 0, deg] }] }]
        }))
    };
    doc.apply(clip(10)).unwrap();
    let first = doc.to_glb().len();
    for deg in 11..30 {
        doc.apply(clip(deg)).unwrap();
    }
    assert_eq!(doc.to_glb().len(), first);
    assert_eq!(doc.ops().len(), 1);
    doc.apply(op(json!({ "op": "remove_clip", "name": "nod" })))
        .unwrap();
    assert!(doc.inspect().clips.is_empty());
    assert!(doc.to_glb().len() < first);
}

#[test]
fn rover_wheels_get_their_own_pivots() {
    let mut doc = Document::from_glb(&fixture("rover.glb")).unwrap();
    let names: Vec<String> = doc
        .inspect()
        .parts
        .iter()
        .map(|p| p.name.clone())
        .filter(|n| n.starts_with("wheel_"))
        .collect();
    assert!(!names.is_empty());
    for name in &names {
        doc.apply(op(
            json!({ "op": "set_pivot", "part": name, "anchor": "center" }),
        ))
        .unwrap();
    }
    let tracks: Vec<_> = names
        .iter()
        .map(|n| json!({ "part": n, "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 0, -360] }] }))
        .collect();
    let warnings = doc
        .apply(op(
            json!({ "op": "clip", "name": "drive", "loop": true, "tracks": tracks }),
        ))
        .unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    validate(&doc.to_glb());
}

#[test]
fn animated_export_has_a_single_scene_root_for_bevy() {
    let mut doc = walker();
    let before = doc.inspect();
    doc.apply(op(json!({
        "op": "clip", "name": "nod",
        "tracks": [{ "part": "head", "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 0, 10] }] }]
    })))
    .unwrap();
    let out = doc.to_glb();
    let gltf = validate(&out);
    let scene = gltf
        .default_scene()
        .or_else(|| gltf.scenes().next())
        .unwrap();
    let roots: Vec<_> = scene.nodes().collect();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].name(), Some("root"));
    assert_eq!(roots[0].children().count(), 13);
    let after = Document::from_glb(&out).unwrap().inspect();
    for p in &before.parts {
        let q = part(&after, &p.name);
        assert!(close(
            p.bounds.as_ref().unwrap().min,
            q.bounds.as_ref().unwrap().min
        ));
    }
    let still_flat = walker().to_glb();
    assert_eq!(
        validate(&still_flat)
            .scenes()
            .next()
            .unwrap()
            .nodes()
            .count(),
        13
    );
}

#[test]
fn re_editing_an_exported_file_does_not_nest_the_root_again() {
    let mut doc = walker();
    doc.apply(op(json!({
        "op": "clip", "name": "nod",
        "tracks": [{ "part": "head", "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 0, 10] }] }]
    })))
    .unwrap();
    let mut doc = Document::from_glb(&doc.to_glb()).unwrap();
    // A part moved back to the scene root sits next to the `root` wrapper.
    doc.apply(op(json!({ "op": "parent", "part": "antenna" })))
        .unwrap();
    let before = doc.inspect();
    let out = Document::from_glb(&doc.to_glb()).unwrap().to_glb();
    let gltf = validate(&out);
    let roots: Vec<_> = gltf.scenes().next().unwrap().nodes().collect();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].name(), Some("root"));
    assert_eq!(roots[0].children().count(), 13);
    let after = Document::from_glb(&out).unwrap().inspect();
    assert!(after.parts.iter().all(|p| p.name != "root_1"));
    assert_eq!(after.parts.len(), 14);
    for p in before.parts.iter().filter(|p| p.bounds.is_some()) {
        let q = part(&after, &p.name);
        assert!(close(
            p.bounds.as_ref().unwrap().min,
            q.bounds.as_ref().unwrap().min
        ));
    }
}

#[test]
fn removing_a_clip_created_in_the_script_drops_both_from_the_log() {
    let mut doc = walker();
    doc.apply(op(json!({
        "op": "clip", "name": "tmp",
        "tracks": [{ "part": "head", "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, 0, 10] }] }]
    })))
    .unwrap();
    doc.apply(op(json!({ "op": "remove_clip", "name": "tmp" })))
        .unwrap();
    assert!(doc.ops().is_empty(), "{:?}", doc.ops().len());
    doc.apply(op(json!({ "op": "remove_clip", "name": "from_file" })))
        .unwrap();
    assert_eq!(doc.ops().len(), 1);
}
