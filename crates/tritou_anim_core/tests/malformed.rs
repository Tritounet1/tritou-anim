//! Malformed files must be refused with an error, never make the library panic
//! (a panic would kill the MCP server and lose the session).

use serde_json::{Value, json};
use tritou_anim_core::{AnimError, Document};

fn glb(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut text = serde_json::to_vec(json).unwrap();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    let mut bin = bin.to_vec();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let total = 12 + 8 + text.len() + if bin.is_empty() { 0 } else { 8 + bin.len() };
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    if !bin.is_empty() {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
    }
    out
}

/// One triangle part plus a 2-key animation; `edit` corrupts it.
fn model(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    for v in [0.0f32, 1.0] {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    for v in [0.0f32, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bin.extend_from_slice(&v.to_le_bytes());
    }
    let mut json = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "box", "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 1, "componentType": 5126, "count": 2, "type": "SCALAR" },
            { "bufferView": 2, "componentType": 5126, "count": 2, "type": "VEC3" }
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 36 },
            { "buffer": 0, "byteOffset": 36, "byteLength": 8 },
            { "buffer": 0, "byteOffset": 44, "byteLength": 24 }
        ],
        "buffers": [{ "byteLength": 68 }],
        "animations": [{
            "name": "move",
            "channels": [{ "sampler": 0, "target": { "node": 0, "path": "translation" } }],
            "samplers": [{ "input": 1, "output": 2 }]
        }]
    });
    edit(&mut json);
    glb(&json, &bin)
}

fn refused(bytes: &[u8], needle: &str) {
    match Document::from_glb(bytes) {
        Ok(_) => panic!("a malformed file was accepted (expected an error about {needle:?})"),
        Err(e) => {
            assert!(matches!(e, AnimError::InvalidGlb(_)), "{e}");
            assert!(e.to_string().contains(needle), "{e}");
        }
    }
}

#[test]
fn the_valid_model_loads_and_works() {
    let doc = Document::from_glb(&model(|_| {})).expect("valid model");
    assert_eq!(doc.inspect().clips.len(), 1);
    doc.check_clip("move", 4).expect("check");
}

#[test]
fn animation_targeting_a_missing_node_is_refused() {
    refused(
        &model(|j| j["animations"][0]["channels"][0]["target"]["node"] = json!(999)),
        "node 999",
    );
}

#[test]
fn missing_child_node_is_refused() {
    refused(
        &model(|j| j["nodes"][0]["children"] = json!([999])),
        "node 999",
    );
}

#[test]
fn missing_scene_node_is_refused() {
    refused(
        &model(|j| j["scenes"][0]["nodes"] = json!([0, 7])),
        "node 7",
    );
}

#[test]
fn missing_mesh_is_refused() {
    refused(&model(|j| j["nodes"][0]["mesh"] = json!(5)), "mesh 5");
}

#[test]
fn missing_sampler_and_accessors_are_refused() {
    refused(
        &model(|j| j["animations"][0]["channels"][0]["sampler"] = json!(3)),
        "sampler 3",
    );
    refused(
        &model(|j| j["animations"][0]["samplers"][0]["output"] = json!(42)),
        "accessor 42",
    );
    refused(
        &model(|j| j["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = json!(9)),
        "accessor 9",
    );
    refused(
        &model(|j| j["accessors"][0]["bufferView"] = json!(8)),
        "bufferView 8",
    );
}

#[test]
fn huge_counts_and_offsets_do_not_overflow() {
    refused(
        &model(|j| j["accessors"][0]["count"] = json!(u64::MAX / 2)),
        "overruns",
    );
    refused(
        &model(|j| j["accessors"][1]["byteOffset"] = json!(u64::MAX - 2)),
        "overruns",
    );
    refused(
        &model(|j| j["bufferViews"][1]["byteLength"] = json!(u64::MAX)),
        "overruns",
    );
    refused(
        &model(|j| j["bufferViews"][0]["byteStride"] = json!(u64::MAX / 4)),
        "overruns",
    );
}

#[test]
fn non_object_entries_are_refused() {
    refused(&model(|j| j["nodes"] = json!([5])), "node 0");
    refused(&model(|j| j["scenes"] = json!(["x"])), "scene 0");
    refused(&glb(&json!([1, 2, 3]), &[]), "object");
}

#[test]
fn an_unreadable_embedded_script_is_reported_not_silently_dropped() {
    let bytes = model(
        |j| j["asset"]["extras"] = json!({ "tritou_anim": { "version": "9.9.9", "ops": [{ "op": "explode", "part": "box" }] } }),
    );
    let doc = Document::from_glb(&bytes).expect("the model itself is fine");
    assert!(doc.ops().is_empty());
    let warnings = doc.inspect().warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("9.9.9") && warnings[0].contains("explode"),
        "{warnings:?}"
    );
    assert!(
        Document::from_glb(&model(|_| {}))
            .unwrap()
            .inspect()
            .warnings
            .is_empty()
    );
}
