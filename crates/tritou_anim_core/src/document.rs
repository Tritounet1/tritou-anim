use std::collections::{BTreeMap, BTreeSet};

use glam::{DMat4, DQuat, DVec3};
use serde_json::{Value, json};

use crate::error::{AnimError, Result};
use crate::glb::{self, Glb};
use crate::ops::Op;

const COMPONENT_FLOAT: u64 = 5126;
const MODE_TRIANGLES: u64 = 4;
const GC_SAFE_EXTENSIONS: &[&str] = &[
    "KHR_materials_emissive_strength",
    "KHR_materials_ior",
    "KHR_materials_specular",
    "KHR_materials_transmission",
    "KHR_materials_unlit",
    "KHR_materials_clearcoat",
    "KHR_materials_sheen",
    "KHR_materials_volume",
    "KHR_texture_transform",
    "KHR_lights_punctual",
];

pub(crate) struct MeshPart {
    pub(crate) positions: Vec<DVec3>,
    pub(crate) indices: Vec<u32>,
    pub(crate) color: [f64; 3],
}

#[derive(Clone)]
pub struct Document {
    pub(crate) json: Value,
    pub(crate) bin: Vec<u8>,
    pub(crate) ops: Vec<Op>,
    /// Problems found while loading that did not prevent it (reported by `inspect`).
    pub(crate) load_warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: DVec3,
    pub max: DVec3,
}

impl Aabb {
    pub(crate) fn empty() -> Self {
        Self {
            min: DVec3::splat(f64::INFINITY),
            max: DVec3::splat(f64::NEG_INFINITY),
        }
    }

    pub(crate) fn add(&mut self, p: DVec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    pub fn is_valid(&self) -> bool {
        self.min.x <= self.max.x
    }

    pub fn center(&self) -> DVec3 {
        (self.min + self.max) * 0.5
    }

    pub fn union(&self, other: &Aabb) -> Aabb {
        Aabb {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
}

struct FloatLayout {
    offset: usize,
    stride: usize,
    count: usize,
}

fn vec3_of(value: Option<&Value>, default: DVec3) -> DVec3 {
    match value.and_then(Value::as_array) {
        Some(a) if a.len() == 3 => DVec3::new(
            a[0].as_f64().unwrap_or(default.x),
            a[1].as_f64().unwrap_or(default.y),
            a[2].as_f64().unwrap_or(default.z),
        ),
        _ => default,
    }
}

fn quat_of(value: Option<&Value>) -> DQuat {
    match value.and_then(Value::as_array) {
        Some(a) if a.len() == 4 => DQuat::from_xyzw(
            a[0].as_f64().unwrap_or(0.0),
            a[1].as_f64().unwrap_or(0.0),
            a[2].as_f64().unwrap_or(0.0),
            a[3].as_f64().unwrap_or(1.0),
        )
        .normalize(),
        _ => DQuat::IDENTITY,
    }
}

fn index_of(value: Option<&Value>) -> Option<usize> {
    value.and_then(Value::as_u64).map(|v| v as usize)
}

/// End (exclusive) of `count` elements of `size` bytes, `stride` apart, starting at `offset`;
/// `None` on overflow.
fn span_end(offset: usize, stride: usize, count: usize, size: usize) -> Option<usize> {
    if count == 0 {
        return Some(offset);
    }
    offset
        .checked_add(stride.checked_mul(count - 1)?)?
        .checked_add(size)
}

fn component_size(component_type: u64) -> Option<usize> {
    match component_type {
        5120 | 5121 => Some(1),
        5122 | 5123 => Some(2),
        5125 | 5126 => Some(4),
        _ => None,
    }
}

/// Size in bytes of one element (matrix columns are padded to 4 bytes).
fn element_size(ty: &str, component: usize) -> Option<usize> {
    let pad4 = |n: usize| n.div_ceil(4) * 4;
    Some(match ty {
        "SCALAR" => component,
        "VEC2" => 2 * component,
        "VEC3" => 3 * component,
        "VEC4" => 4 * component,
        "MAT2" => 2 * pad4(2 * component),
        "MAT3" => 3 * pad4(3 * component),
        "MAT4" => 4 * pad4(4 * component),
        _ => return None,
    })
}

fn f32_json(v: f64) -> Value {
    json!(v as f32)
}

impl Document {
    pub fn from_glb(bytes: &[u8]) -> Result<Self> {
        let Glb { json, bin } = glb::parse(bytes)?;
        let mut load_warnings = Vec::new();
        let ops = match json.pointer("/asset/extras/tritou_anim/ops") {
            Some(v) => serde_json::from_value(v.clone()).unwrap_or_else(|e| {
                let version = json
                    .pointer("/asset/extras/tritou_anim/version")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                load_warnings.push(format!(
                    "the operation script embedded in this file (written by tritou-anim {version}) could not be read and is ignored: {e}. \
Its clips and pivots are still in the model, but exporting will embed only the operations applied from now on"
                ));
                Vec::new()
            }),
            None => Vec::new(),
        };
        let mut doc = Self {
            json,
            bin,
            ops,
            load_warnings,
        };
        doc.validate()?;
        doc.normalize_matrices();
        Ok(doc)
    }

    /// Refuses files whose cross-references point nowhere or whose data overruns the binary
    /// buffer, so that the rest of the code can index nodes, meshes and accessors safely.
    fn validate(&self) -> Result<()> {
        let bad = |msg: String| Err(AnimError::InvalidGlb(msg));
        if !self.json.is_object() {
            return bad("the JSON chunk is not an object".into());
        }
        for (key, what) in [
            ("nodes", "node"),
            ("scenes", "scene"),
            ("meshes", "mesh"),
            ("accessors", "accessor"),
            ("bufferViews", "bufferView"),
            ("buffers", "buffer"),
            ("animations", "animation"),
            ("skins", "skin"),
        ] {
            if let Some(i) = self.array(key).iter().position(|v| !v.is_object()) {
                return bad(format!("{what} {i} is not an object"));
            }
        }
        let count = |key: &str| self.array(key).len();
        let (nodes, meshes, accessors, views) = (
            count("nodes"),
            count("meshes"),
            count("accessors"),
            count("bufferViews"),
        );
        let check =
            |value: Option<&Value>, len: usize, what: &str, owner: &dyn Fn() -> String| match value
            {
                None => Ok(()),
                Some(v) => match v.as_u64() {
                    Some(i) if (i as u128) < len as u128 => Ok(()),
                    _ => bad(format!(
                        "{} refers to {what} {v}, but the file has {len} {what}s",
                        owner()
                    )),
                },
            };
        let each = |value: Option<&Value>| -> Vec<Value> {
            value.and_then(Value::as_array).cloned().unwrap_or_default()
        };

        if self.json.get("scene").is_some() {
            check(self.json.get("scene"), count("scenes"), "scene", &|| {
                "the default scene".into()
            })?;
        }
        for (s, scene) in self.array("scenes").iter().enumerate() {
            for v in each(scene.get("nodes")) {
                check(Some(&v), nodes, "node", &|| format!("scene {s}"))?;
            }
        }
        for (n, node) in self.array("nodes").iter().enumerate() {
            let owner = || format!("node {n}");
            for v in each(node.get("children")) {
                check(Some(&v), nodes, "node", &owner)?;
            }
            check(node.get("mesh"), meshes, "mesh", &owner)?;
            check(node.get("skin"), count("skins"), "skin", &owner)?;
        }
        for (m, mesh) in self.array("meshes").iter().enumerate() {
            for (p, prim) in each(mesh.get("primitives")).iter().enumerate() {
                let owner = || format!("mesh {m} primitive {p}");
                let mut refs: Vec<Value> = prim
                    .get("attributes")
                    .and_then(Value::as_object)
                    .map(|o| o.values().cloned().collect())
                    .unwrap_or_default();
                refs.extend(prim.get("indices").cloned());
                for target in each(prim.get("targets")) {
                    refs.extend(
                        target
                            .as_object()
                            .into_iter()
                            .flat_map(|o| o.values().cloned()),
                    );
                }
                for v in refs {
                    check(Some(&v), accessors, "accessor", &owner)?;
                }
            }
        }
        for (a, anim) in self.array("animations").iter().enumerate() {
            let samplers = each(anim.get("samplers"));
            for (c, ch) in each(anim.get("channels")).iter().enumerate() {
                let owner = || format!("animation {a} channel {c}");
                check(ch.get("sampler"), samplers.len(), "sampler", &owner)?;
                check(ch.pointer("/target/node"), nodes, "node", &owner)?;
            }
            for (k, s) in samplers.iter().enumerate() {
                let owner = || format!("animation {a} sampler {k}");
                check(s.get("input"), accessors, "accessor", &owner)?;
                check(s.get("output"), accessors, "accessor", &owner)?;
            }
        }
        for (k, skin) in self.array("skins").iter().enumerate() {
            let owner = || format!("skin {k}");
            check(
                skin.get("inverseBindMatrices"),
                accessors,
                "accessor",
                &owner,
            )?;
            for v in each(skin.get("joints")) {
                check(Some(&v), nodes, "node", &owner)?;
            }
        }
        for (k, image) in self.array("images").iter().enumerate() {
            check(image.get("bufferView"), views, "bufferView", &|| {
                format!("image {k}")
            })?;
        }
        for (k, view) in self.array("bufferViews").iter().enumerate() {
            check(view.get("buffer"), count("buffers"), "buffer", &|| {
                format!("bufferView {k}")
            })?;
            let start = index_of(view.get("byteOffset")).unwrap_or(0);
            let len = index_of(view.get("byteLength")).unwrap_or(0);
            if start
                .checked_add(len)
                .is_none_or(|end| end > self.bin.len())
            {
                return bad(format!("bufferView {k} overruns the binary buffer"));
            }
        }
        for (k, acc) in self.array("accessors").iter().enumerate() {
            let owner = || format!("accessor {k}");
            check(acc.get("bufferView"), views, "bufferView", &owner)?;
            check(
                acc.pointer("/sparse/indices/bufferView"),
                views,
                "bufferView",
                &owner,
            )?;
            check(
                acc.pointer("/sparse/values/bufferView"),
                views,
                "bufferView",
                &owner,
            )?;
            let Some(view) = index_of(acc.get("bufferView")).map(|v| &self.array("bufferViews")[v])
            else {
                continue;
            };
            let size = acc
                .get("componentType")
                .and_then(Value::as_u64)
                .and_then(component_size)
                .and_then(|c| element_size(acc.get("type").and_then(Value::as_str)?, c));
            let Some(size) = size else {
                return bad(format!("accessor {k} has an unknown componentType or type"));
            };
            let view_len = index_of(view.get("byteLength")).unwrap_or(0);
            let stride = index_of(view.get("byteStride")).unwrap_or(size);
            let count = index_of(acc.get("count")).unwrap_or(0);
            let offset = index_of(acc.get("byteOffset")).unwrap_or(0);
            if span_end(offset, stride, count, size).is_none_or(|end| end > view_len) {
                return bad(format!("accessor {k} overruns its bufferView"));
            }
        }
        Ok(())
    }

    fn normalize_matrices(&mut self) {
        for i in 0..self.node_count() {
            if self.node(i).get("matrix").is_some() {
                let (t, r, s) = self.local_trs(i);
                self.set_local_trs(i, t, r, s);
            }
        }
    }

    pub fn to_glb(&self) -> Vec<u8> {
        let mut doc = self.clone();
        if !doc.array("animations").is_empty() {
            doc.wrap_scene_roots();
        }
        doc.collect_garbage();
        let ops = serde_json::to_value(&doc.ops).unwrap_or_else(|_| json!([]));
        if !doc.json["asset"].is_object() {
            doc.json["asset"] = json!({ "version": "2.0" });
        }
        if !doc.json["asset"]["extras"].is_object() {
            doc.json["asset"]["extras"] = json!({});
        }
        doc.json["asset"]["extras"]["tritou_anim"] =
            json!({ "version": env!("CARGO_PKG_VERSION"), "ops": ops });
        if doc.bin.is_empty() {
            if doc.array("bufferViews").is_empty()
                && let Some(obj) = doc.json.as_object_mut()
            {
                obj.remove("buffers");
                obj.remove("bufferViews");
            }
        } else {
            while !doc.bin.len().is_multiple_of(4) {
                doc.bin.push(0);
            }
            let length = doc.bin.len();
            let buffers = doc.array_mut("buffers");
            if buffers.is_empty() {
                buffers.push(json!({}));
            }
            buffers[0]["byteLength"] = json!(length);
        }
        if let Some(obj) = doc.json.as_object_mut() {
            obj.retain(|_, v| !v.as_array().is_some_and(Vec::is_empty));
        }
        glb::write(&Glb {
            json: doc.json,
            bin: doc.bin,
        })
    }

    /// Whether `node` is a `root` wrapper added by an earlier export: marked as such (or, for
    /// files from before the marker, named `root`/`root_N`), without mesh, transform or animation.
    fn is_root_wrapper(&self, node: usize) -> bool {
        let n = self.node(node);
        let marked = n
            .pointer("/extras/tritou_anim_root")
            .and_then(Value::as_bool)
            == Some(true);
        let legacy_name = n.get("name").and_then(Value::as_str).is_some_and(|name| {
            name == "root"
                || name
                    .strip_prefix("root_")
                    .is_some_and(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
        });
        let (t, r, s) = self.local_trs(node);
        (marked || legacy_name)
            && ["mesh", "camera", "skin", "weights"]
                .iter()
                .all(|k| n.get(k).is_none())
            && t.abs_diff_eq(DVec3::ZERO, 1e-9)
            && r.abs_diff_eq(DQuat::IDENTITY, 1e-9)
            && s.abs_diff_eq(DVec3::ONE, 1e-9)
            && self.animated_channels(node).is_empty()
    }

    fn wrap_scene_roots(&mut self) {
        let roots = self.scene_roots_mut().clone();
        if roots.len() <= 1 {
            return;
        }
        let wrappers: Vec<usize> = roots
            .iter()
            .filter_map(|v| index_of(Some(v)))
            .filter(|&r| self.is_root_wrapper(r))
            .collect();
        if let [wrapper] = wrappers[..] {
            // Re-export of an edited file: reuse its wrapper instead of nesting a `root_1`.
            let others: Vec<Value> = roots
                .into_iter()
                .filter(|v| index_of(Some(v)) != Some(wrapper))
                .collect();
            let node = self.node_mut(wrapper);
            if !node["children"].is_array() {
                node["children"] = json!([]);
            }
            if let Some(children) = node["children"].as_array_mut() {
                children.extend(others);
            }
            *self.scene_roots_mut() = vec![json!(wrapper)];
            return;
        }
        let taken: BTreeSet<String> = (0..self.node_count()).map(|i| self.part_name(i)).collect();
        let name = std::iter::once("root".to_string())
            .chain((1..).map(|k| format!("root_{k}")))
            .find(|n| !taken.contains(n))
            .unwrap_or_else(|| "root".into());
        let nodes = self.array_mut("nodes");
        nodes.push(
            json!({ "name": name, "children": roots, "extras": { "tritou_anim_root": true } }),
        );
        let root = nodes.len() - 1;
        *self.scene_roots_mut() = vec![json!(root)];
    }

    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    /// Problems found while loading the file that did not prevent it, e.g. an embedded script
    /// that could not be read.
    pub fn load_warnings(&self) -> &[String] {
        &self.load_warnings
    }

    pub(crate) fn array(&self, key: &str) -> &[Value] {
        self.json
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(crate) fn array_mut(&mut self, key: &str) -> &mut Vec<Value> {
        if !self.json[key].is_array() {
            self.json[key] = json!([]);
        }
        match self.json[key].as_array_mut() {
            Some(a) => a,
            None => unreachable!(),
        }
    }

    pub(crate) fn node_count(&self) -> usize {
        self.array("nodes").len()
    }

    pub(crate) fn node(&self, i: usize) -> &Value {
        static NULL: Value = Value::Null;
        self.array("nodes").get(i).unwrap_or(&NULL)
    }

    pub(crate) fn node_mut(&mut self, i: usize) -> &mut Value {
        &mut self.array_mut("nodes")[i]
    }

    pub fn part_name(&self, i: usize) -> String {
        match self.node(i).get("name").and_then(Value::as_str) {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => format!("node_{i}"),
        }
    }

    pub fn find_part(&self, name: &str) -> Result<usize> {
        let matches: Vec<usize> = (0..self.node_count())
            .filter(|&i| self.part_name(i) == name)
            .collect();
        match matches.as_slice() {
            [i] => Ok(*i),
            [] => {
                let mut names: Vec<String> =
                    (0..self.node_count()).map(|i| self.part_name(i)).collect();
                let total = names.len();
                names.truncate(80);
                let mut available = names.join(", ");
                if total > 80 {
                    available.push_str(&format!(" … ({total} parts in total)"));
                }
                Err(AnimError::UnknownPart {
                    name: name.to_string(),
                    available,
                })
            }
            _ => Err(AnimError::AmbiguousPart(name.to_string())),
        }
    }

    pub(crate) fn children(&self, i: usize) -> Vec<usize> {
        self.node(i)
            .get("children")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_u64)
                    .map(|c| c as usize)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn parents(&self) -> Vec<Option<usize>> {
        let mut parents = vec![None; self.node_count()];
        for i in 0..self.node_count() {
            for c in self.children(i) {
                if c < parents.len() {
                    parents[c] = Some(i);
                }
            }
        }
        parents
    }

    pub(crate) fn mesh_of(&self, i: usize) -> Option<usize> {
        index_of(self.node(i).get("mesh"))
    }

    pub(crate) fn local_trs(&self, i: usize) -> (DVec3, DQuat, DVec3) {
        let node = self.node(i);
        if let Some(m) = node
            .get("matrix")
            .and_then(Value::as_array)
            .filter(|m| m.len() == 16)
        {
            let mut cols = [0.0; 16];
            for (k, v) in m.iter().enumerate() {
                cols[k] = v.as_f64().unwrap_or(0.0);
            }
            let (s, r, t) = DMat4::from_cols_array(&cols).to_scale_rotation_translation();
            return (t, r.normalize(), s);
        }
        (
            vec3_of(node.get("translation"), DVec3::ZERO),
            quat_of(node.get("rotation")),
            vec3_of(node.get("scale"), DVec3::ONE),
        )
    }

    pub(crate) fn set_local_trs(&mut self, i: usize, t: DVec3, r: DQuat, s: DVec3) {
        let Some(node) = self.node_mut(i).as_object_mut() else {
            return;
        };
        node.remove("matrix");
        if t.abs_diff_eq(DVec3::ZERO, 1e-9) {
            node.remove("translation");
        } else {
            node.insert(
                "translation".into(),
                json!([t.x as f32, t.y as f32, t.z as f32]),
            );
        }
        let r = r.normalize();
        if r.abs_diff_eq(DQuat::IDENTITY, 1e-9) {
            node.remove("rotation");
        } else {
            node.insert(
                "rotation".into(),
                json!([r.x as f32, r.y as f32, r.z as f32, r.w as f32]),
            );
        }
        if s.abs_diff_eq(DVec3::ONE, 1e-9) {
            node.remove("scale");
        } else {
            node.insert("scale".into(), json!([s.x as f32, s.y as f32, s.z as f32]));
        }
    }

    pub(crate) fn local_matrix(&self, i: usize) -> DMat4 {
        let (t, r, s) = self.local_trs(i);
        DMat4::from_scale_rotation_translation(s, r, t)
    }

    pub(crate) fn world_matrix(&self, i: usize) -> DMat4 {
        let parents = self.parents();
        let mut m = self.local_matrix(i);
        let mut cur = parents[i];
        let mut guard = 0;
        while let Some(p) = cur {
            m = self.local_matrix(p) * m;
            cur = parents[p];
            guard += 1;
            if guard > parents.len() {
                break;
            }
        }
        m
    }

    pub(crate) fn is_descendant(&self, candidate: usize, ancestor: usize) -> bool {
        let parents = self.parents();
        let mut cur = parents[candidate];
        let mut guard = 0;
        while let Some(p) = cur {
            if p == ancestor {
                return true;
            }
            cur = parents[p];
            guard += 1;
            if guard > parents.len() {
                break;
            }
        }
        false
    }

    pub(crate) fn default_scene(&self) -> usize {
        index_of(self.json.get("scene")).unwrap_or(0)
    }

    pub(crate) fn scene_roots_mut(&mut self) -> &mut Vec<Value> {
        let scene = self.default_scene();
        let scenes = self.array_mut("scenes");
        while scenes.len() <= scene {
            scenes.push(json!({ "nodes": [] }));
        }
        if !scenes[scene]["nodes"].is_array() {
            scenes[scene]["nodes"] = json!([]);
        }
        match scenes[scene]["nodes"].as_array_mut() {
            Some(a) => a,
            None => unreachable!(),
        }
    }

    /// Indices of the scenes that list `node`'s top ancestor (or `node` itself) as a root.
    pub(crate) fn scenes_showing(&self, node: usize) -> Vec<usize> {
        let parents = self.parents();
        let mut top = node;
        for _ in 0..parents.len() {
            match parents[top] {
                Some(p) => top = p,
                None => break,
            }
        }
        self.array("scenes")
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.get("nodes")
                    .and_then(Value::as_array)
                    .is_some_and(|n| n.iter().any(|v| v.as_u64() == Some(top as u64)))
            })
            .map(|(k, _)| k)
            .collect()
    }

    pub(crate) fn detach(&mut self, i: usize) {
        for n in 0..self.node_count() {
            if let Some(children) = self
                .node_mut(n)
                .get_mut("children")
                .and_then(Value::as_array_mut)
            {
                children.retain(|c| c.as_u64() != Some(i as u64));
                if children.is_empty()
                    && let Some(obj) = self.node_mut(n).as_object_mut()
                {
                    obj.remove("children");
                }
            }
        }
        for scene in self.array_mut("scenes") {
            if let Some(nodes) = scene.get_mut("nodes").and_then(Value::as_array_mut) {
                nodes.retain(|c| c.as_u64() != Some(i as u64));
            }
        }
    }

    pub(crate) fn animated_channels(&self, node: usize) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (a, anim) in self.array("animations").iter().enumerate() {
            let name = anim
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or(format!("animation_{a}"));
            for ch in anim
                .get("channels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if index_of(ch.pointer("/target/node")) == Some(node) {
                    let path = ch
                        .pointer("/target/path")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string();
                    out.push((name.clone(), path));
                }
            }
        }
        out
    }

    pub(crate) fn is_skinned_or_joint(&self, node: usize) -> bool {
        if self.node(node).get("skin").is_some() {
            return true;
        }
        self.array("skins").iter().any(|skin| {
            skin.get("joints")
                .and_then(Value::as_array)
                .is_some_and(|j| j.iter().any(|v| v.as_u64() == Some(node as u64)))
        })
    }

    pub(crate) fn primitives(&self, mesh: usize) -> &[Value] {
        self.array("meshes")
            .get(mesh)
            .and_then(|m| m.get("primitives"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn float_layout(&self, accessor: usize, ty: &str, comps: usize) -> Result<FloatLayout> {
        let acc = self
            .array("accessors")
            .get(accessor)
            .ok_or_else(|| AnimError::Unsupported(format!("accessor {accessor} is missing")))?;
        if acc.get("componentType").and_then(Value::as_u64) != Some(COMPONENT_FLOAT) {
            return Err(AnimError::Unsupported(format!(
                "accessor {accessor} is not float (quantized meshes are not supported)"
            )));
        }
        if acc.get("type").and_then(Value::as_str) != Some(ty) {
            return Err(AnimError::Unsupported(format!(
                "accessor {accessor} is not {ty}"
            )));
        }
        if acc.get("sparse").is_some() {
            return Err(AnimError::Unsupported(format!(
                "accessor {accessor} is sparse"
            )));
        }
        let view_index = index_of(acc.get("bufferView")).ok_or_else(|| {
            AnimError::Unsupported(format!("accessor {accessor} has no bufferView"))
        })?;
        let view = self
            .array("bufferViews")
            .get(view_index)
            .ok_or_else(|| AnimError::Unsupported(format!("bufferView {view_index} is missing")))?;
        if index_of(view.get("buffer")).unwrap_or(0) != 0 {
            return Err(AnimError::Unsupported("several buffers".into()));
        }
        let offset = index_of(view.get("byteOffset"))
            .unwrap_or(0)
            .checked_add(index_of(acc.get("byteOffset")).unwrap_or(0));
        let stride = index_of(view.get("byteStride")).unwrap_or(comps * 4);
        let count = index_of(acc.get("count")).unwrap_or(0);
        let overrun =
            || AnimError::InvalidGlb(format!("accessor {accessor} overruns the binary buffer"));
        let offset = offset.ok_or_else(overrun)?;
        if count > 0
            && span_end(offset, stride, count, comps * 4).is_none_or(|end| end > self.bin.len())
        {
            return Err(overrun());
        }
        Ok(FloatLayout {
            offset,
            stride,
            count,
        })
    }

    fn read_f32(&self, at: usize) -> f64 {
        f32::from_le_bytes([
            self.bin[at],
            self.bin[at + 1],
            self.bin[at + 2],
            self.bin[at + 3],
        ]) as f64
    }

    pub(crate) fn read_vec3(&self, accessor: usize) -> Result<Vec<DVec3>> {
        let l = self.float_layout(accessor, "VEC3", 3)?;
        Ok((0..l.count)
            .map(|k| {
                let at = l.offset + k * l.stride;
                DVec3::new(
                    self.read_f32(at),
                    self.read_f32(at + 4),
                    self.read_f32(at + 8),
                )
            })
            .collect())
    }

    pub(crate) fn read_vec4(&self, accessor: usize) -> Result<Vec<[f64; 4]>> {
        let l = self.float_layout(accessor, "VEC4", 4)?;
        Ok((0..l.count)
            .map(|k| {
                let at = l.offset + k * l.stride;
                [
                    self.read_f32(at),
                    self.read_f32(at + 4),
                    self.read_f32(at + 8),
                    self.read_f32(at + 12),
                ]
            })
            .collect())
    }

    pub(crate) fn read_indices(&self, accessor: usize) -> Result<Vec<u32>> {
        let acc = self
            .array("accessors")
            .get(accessor)
            .ok_or_else(|| AnimError::Unsupported(format!("accessor {accessor} is missing")))?;
        let size = match acc.get("componentType").and_then(Value::as_u64) {
            Some(5121) => 1,
            Some(5123) => 2,
            Some(5125) => 4,
            _ => {
                return Err(AnimError::Unsupported(format!(
                    "accessor {accessor} is not an index accessor"
                )));
            }
        };
        let view_index = index_of(acc.get("bufferView")).ok_or_else(|| {
            AnimError::Unsupported(format!("accessor {accessor} has no bufferView"))
        })?;
        let view = self
            .array("bufferViews")
            .get(view_index)
            .ok_or_else(|| AnimError::Unsupported(format!("bufferView {view_index} is missing")))?;
        let count = index_of(acc.get("count")).unwrap_or(0);
        let end = index_of(view.get("byteOffset"))
            .unwrap_or(0)
            .checked_add(index_of(acc.get("byteOffset")).unwrap_or(0))
            .and_then(|offset| Some((offset, offset.checked_add(count.checked_mul(size)?)?)));
        let Some((offset, _)) = end.filter(|&(_, end)| end <= self.bin.len()) else {
            return Err(AnimError::InvalidGlb(format!(
                "accessor {accessor} overruns the binary buffer"
            )));
        };
        Ok((0..count)
            .map(|k| {
                let at = offset + k * size;
                match size {
                    1 => self.bin[at] as u32,
                    2 => u16::from_le_bytes([self.bin[at], self.bin[at + 1]]) as u32,
                    _ => u32::from_le_bytes([
                        self.bin[at],
                        self.bin[at + 1],
                        self.bin[at + 2],
                        self.bin[at + 3],
                    ]),
                }
            })
            .collect())
    }

    pub(crate) fn mesh_geometry(&self, mesh: usize) -> Vec<MeshPart> {
        let mut out = Vec::new();
        for prim in self.primitives(mesh) {
            if prim
                .get("mode")
                .and_then(Value::as_u64)
                .unwrap_or(MODE_TRIANGLES)
                != MODE_TRIANGLES
            {
                continue;
            }
            let Some(pos) = index_of(prim.pointer("/attributes/POSITION")) else {
                continue;
            };
            let Ok(positions) = self.read_vec3(pos) else {
                continue;
            };
            let indices = match index_of(prim.get("indices")) {
                Some(i) => match self.read_indices(i) {
                    Ok(idx) => idx,
                    Err(_) => continue,
                },
                None => (0..positions.len() as u32).collect(),
            };
            let color = index_of(prim.get("material"))
                .and_then(|m| self.array("materials").get(m))
                .and_then(|m| m.pointer("/pbrMetallicRoughness/baseColorFactor"))
                .and_then(Value::as_array)
                .map(|c| {
                    let f = |k: usize| c.get(k).and_then(Value::as_f64).unwrap_or(0.8);
                    [f(0), f(1), f(2)]
                })
                .unwrap_or([0.8, 0.8, 0.8]);
            out.push(MeshPart {
                positions,
                indices,
                color,
            });
        }
        out
    }

    pub(crate) fn read_scalars(&self, accessor: usize) -> Result<Vec<f64>> {
        let l = self.float_layout(accessor, "SCALAR", 1)?;
        Ok((0..l.count)
            .map(|k| self.read_f32(l.offset + k * l.stride))
            .collect())
    }

    fn set_min_max(&mut self, accessor: usize, points: &[DVec3]) {
        let mut b = Aabb::empty();
        for p in points {
            b.add(DVec3::new(
                p.x as f32 as f64,
                p.y as f32 as f64,
                p.z as f32 as f64,
            ));
        }
        if b.is_valid() {
            let acc = &mut self.array_mut("accessors")[accessor];
            acc["min"] = json!([f32_json(b.min.x), f32_json(b.min.y), f32_json(b.min.z)]);
            acc["max"] = json!([f32_json(b.max.x), f32_json(b.max.y), f32_json(b.max.z)]);
        }
    }

    pub(crate) fn write_vec3_in_place(&mut self, accessor: usize, points: &[DVec3]) -> Result<()> {
        let l = self.float_layout(accessor, "VEC3", 3)?;
        for (k, p) in points.iter().enumerate().take(l.count) {
            let at = l.offset + k * l.stride;
            for (c, v) in [p.x, p.y, p.z].into_iter().enumerate() {
                self.bin[at + c * 4..at + c * 4 + 4].copy_from_slice(&(v as f32).to_le_bytes());
            }
        }
        self.set_min_max(accessor, points);
        Ok(())
    }

    pub(crate) fn append_accessor(
        &mut self,
        values: &[f32],
        ty: &str,
        count: usize,
        min_max: Option<(Vec<f32>, Vec<f32>)>,
    ) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let offset = self.bin.len();
        for v in values {
            self.bin.extend_from_slice(&v.to_le_bytes());
        }
        if self.array("buffers").is_empty() {
            self.array_mut("buffers").push(json!({ "byteLength": 0 }));
        }
        let views = self.array_mut("bufferViews");
        views.push(json!({ "buffer": 0, "byteOffset": offset, "byteLength": values.len() * 4 }));
        let view = views.len() - 1;
        let mut acc = json!({ "bufferView": view, "componentType": COMPONENT_FLOAT, "count": count, "type": ty });
        if let Some((min, max)) = min_max {
            acc["min"] = json!(min);
            acc["max"] = json!(max);
        }
        let accessors = self.array_mut("accessors");
        accessors.push(acc);
        accessors.len() - 1
    }

    pub(crate) fn append_vec3_accessor(&mut self, points: &[DVec3]) -> usize {
        let flat: Vec<f32> = points
            .iter()
            .flat_map(|p| [p.x as f32, p.y as f32, p.z as f32])
            .collect();
        let index = self.append_accessor(&flat, "VEC3", points.len(), None);
        self.set_min_max(index, points);
        index
    }

    fn accessor_ref_counts(&self) -> BTreeMap<usize, usize> {
        let mut counts = BTreeMap::new();
        let mut bump = |v: Option<&Value>| {
            if let Some(i) = index_of(v) {
                *counts.entry(i).or_insert(0) += 1;
            }
        };
        for mesh in self.array("meshes") {
            for prim in mesh
                .get("primitives")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for v in prim
                    .get("attributes")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flat_map(|o| o.values())
                {
                    bump(Some(v));
                }
                bump(prim.get("indices"));
                for target in prim
                    .get("targets")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    for v in target.as_object().into_iter().flat_map(|o| o.values()) {
                        bump(Some(v));
                    }
                }
            }
        }
        for anim in self.array("animations") {
            for s in anim
                .get("samplers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                bump(s.get("input"));
                bump(s.get("output"));
            }
        }
        for skin in self.array("skins") {
            bump(skin.get("inverseBindMatrices"));
        }
        counts
    }

    pub(crate) fn accessor_users(&self, accessor: usize) -> usize {
        self.accessor_ref_counts()
            .get(&accessor)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn mesh_users(&self, mesh: usize) -> usize {
        (0..self.node_count())
            .filter(|&i| self.mesh_of(i) == Some(mesh))
            .count()
    }

    pub(crate) fn ensure_exclusive_mesh(&mut self, node: usize) -> Option<usize> {
        let mesh = self.mesh_of(node)?;
        if self.mesh_users(mesh) <= 1 {
            return Some(mesh);
        }
        let mut copy = self.array("meshes")[mesh].clone();
        if let Some(name) = copy.get("name").and_then(Value::as_str).map(str::to_string) {
            copy["name"] = json!(format!("{name}__{}", self.part_name(node)));
        }
        let meshes = self.array_mut("meshes");
        meshes.push(copy);
        let new_mesh = meshes.len() - 1;
        self.node_mut(node)["mesh"] = json!(new_mesh);
        Some(new_mesh)
    }

    pub fn part_bounds(&self, node: usize) -> Result<Option<Aabb>> {
        let Some(mesh) = self.mesh_of(node) else {
            return Ok(None);
        };
        let world = self.world_matrix(node);
        let mut b = Aabb::empty();
        for prim in self.primitives(mesh) {
            if let Some(acc) = index_of(prim.pointer("/attributes/POSITION")) {
                for p in self.read_vec3(acc)? {
                    b.add(world.transform_point3(p));
                }
            }
        }
        Ok(b.is_valid().then_some(b))
    }

    pub(crate) fn triangle_count(&self, node: usize) -> usize {
        let Some(mesh) = self.mesh_of(node) else {
            return 0;
        };
        self.primitives(mesh)
            .iter()
            .filter(|p| {
                p.get("mode")
                    .and_then(Value::as_u64)
                    .unwrap_or(MODE_TRIANGLES)
                    == MODE_TRIANGLES
            })
            .map(|p| {
                let count = match index_of(p.get("indices")) {
                    Some(i) => self
                        .array("accessors")
                        .get(i)
                        .and_then(|a| index_of(a.get("count"))),
                    None => index_of(p.pointer("/attributes/POSITION"))
                        .and_then(|i| self.array("accessors").get(i))
                        .and_then(|a| index_of(a.get("count"))),
                };
                count.unwrap_or(0) / 3
            })
            .sum()
    }

    pub(crate) fn find_animation(&self, name: &str) -> Option<usize> {
        self.array("animations")
            .iter()
            .position(|a| a.get("name").and_then(Value::as_str) == Some(name))
    }

    fn gc_allowed(&self) -> bool {
        self.array("extensionsUsed")
            .iter()
            .filter_map(Value::as_str)
            .all(|e| GC_SAFE_EXTENSIONS.contains(&e) || e.starts_with("KHR_materials_"))
    }

    pub(crate) fn collect_garbage(&mut self) {
        if !self.gc_allowed() {
            return;
        }
        let used: BTreeSet<usize> = self.accessor_ref_counts().into_keys().collect();
        let accessor_count = self.array("accessors").len();
        let mut acc_map = vec![None; accessor_count];
        let mut kept = Vec::new();
        for (old, acc) in self.array("accessors").iter().enumerate() {
            if used.contains(&old) {
                acc_map[old] = Some(kept.len());
                kept.push(acc.clone());
            }
        }
        self.json["accessors"] = Value::Array(kept);
        let remap = |v: &mut Value, map: &[Option<usize>]| {
            if let Some(new) = index_of(Some(v)).and_then(|i| map.get(i).copied().flatten()) {
                *v = json!(new);
            }
        };
        for mesh in self.array_mut("meshes") {
            for prim in mesh
                .get_mut("primitives")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                for v in prim
                    .get_mut("attributes")
                    .and_then(Value::as_object_mut)
                    .into_iter()
                    .flat_map(|o| o.values_mut())
                {
                    remap(v, &acc_map);
                }
                if let Some(v) = prim.get_mut("indices") {
                    remap(v, &acc_map);
                }
                for target in prim
                    .get_mut("targets")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    for v in target
                        .as_object_mut()
                        .into_iter()
                        .flat_map(|o| o.values_mut())
                    {
                        remap(v, &acc_map);
                    }
                }
            }
        }
        for anim in self.array_mut("animations") {
            for s in anim
                .get_mut("samplers")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                for key in ["input", "output"] {
                    if let Some(v) = s.get_mut(key) {
                        remap(v, &acc_map);
                    }
                }
            }
        }
        for skin in self.array_mut("skins") {
            if let Some(v) = skin.get_mut("inverseBindMatrices") {
                remap(v, &acc_map);
            }
        }

        let mut used_views = BTreeSet::new();
        for acc in self.array("accessors") {
            for ptr in [
                "/bufferView",
                "/sparse/indices/bufferView",
                "/sparse/values/bufferView",
            ] {
                if let Some(v) = index_of(acc.pointer(ptr)) {
                    used_views.insert(v);
                }
            }
        }
        for image in self.array("images") {
            if let Some(v) = index_of(image.get("bufferView")) {
                used_views.insert(v);
            }
        }
        let views = self.array("bufferViews").to_vec();
        let mut view_map = vec![None; views.len()];
        let mut new_views = Vec::new();
        let mut new_bin = Vec::new();
        for (old, view) in views.iter().enumerate() {
            if !used_views.contains(&old) {
                continue;
            }
            while !new_bin.len().is_multiple_of(4) {
                new_bin.push(0);
            }
            let start = index_of(view.get("byteOffset")).unwrap_or(0);
            let len = index_of(view.get("byteLength")).unwrap_or(0);
            let end = start.saturating_add(len).min(self.bin.len());
            let offset = new_bin.len();
            new_bin.extend_from_slice(&self.bin[start.min(end)..end]);
            let mut view = view.clone();
            view["byteOffset"] = json!(offset);
            view_map[old] = Some(new_views.len());
            new_views.push(view);
        }
        self.json["bufferViews"] = Value::Array(new_views);
        self.bin = new_bin;
        for acc in self.array_mut("accessors") {
            for ptr in [
                "/bufferView",
                "/sparse/indices/bufferView",
                "/sparse/values/bufferView",
            ] {
                if let Some(v) = acc.pointer_mut(ptr) {
                    remap(v, &view_map);
                }
            }
        }
        for image in self.array_mut("images") {
            if let Some(v) = image.get_mut("bufferView") {
                remap(v, &view_map);
            }
        }
    }
}
