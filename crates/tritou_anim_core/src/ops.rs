use glam::{DMat4, DQuat, DVec3, EulerRot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::document::{Aabb, Document};
use crate::error::{AnimError, Result};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    Center,
    Bottom,
    Top,
    MinX,
    MaxX,
    MinY,
    MaxY,
    MinZ,
    MaxZ,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Translation,
    Rotation,
    Scale,
}

impl Channel {
    fn gltf_path(self) -> &'static str {
        match self {
            Channel::Translation => "translation",
            Channel::Rotation => "rotation",
            Channel::Scale => "scale",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    #[default]
    Linear,
    Step,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Relative,
    Absolute,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub t: f64,
    pub v: [f64; 3],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub part: String,
    pub channel: Channel,
    #[serde(default)]
    pub interpolation: Interpolation,
    #[serde(default)]
    pub mode: Mode,
    pub keys: Vec<Key>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    SetPivot {
        part: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<Anchor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<[f64; 3]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<[f64; 3]>,
    },
    Parent {
        part: String,
        #[serde(default)]
        parent: Option<String>,
    },
    Clip {
        name: String,
        #[serde(default, rename = "loop", skip_serializing_if = "is_false")]
        looping: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<f64>,
        tracks: Vec<Track>,
    },
    RemoveClip {
        name: String,
    },
}

pub fn parse_script(text: &str) -> Result<Vec<Op>> {
    let value: Value = serde_json::from_str(text)?;
    let ops = match value {
        Value::Object(mut obj) if obj.contains_key("ops") => {
            obj.remove("ops").unwrap_or(Value::Null)
        }
        other => other,
    };
    Ok(serde_json::from_value(ops)?)
}

fn anchor_point(b: &Aabb, anchor: Anchor) -> DVec3 {
    let c = b.center();
    match anchor {
        Anchor::Center => c,
        Anchor::Bottom | Anchor::MinY => DVec3::new(c.x, b.min.y, c.z),
        Anchor::Top | Anchor::MaxY => DVec3::new(c.x, b.max.y, c.z),
        Anchor::MinX => DVec3::new(b.min.x, c.y, c.z),
        Anchor::MaxX => DVec3::new(b.max.x, c.y, c.z),
        Anchor::MinZ => DVec3::new(c.x, c.y, b.min.z),
        Anchor::MaxZ => DVec3::new(c.x, c.y, b.max.z),
    }
}

fn euler_deg(v: [f64; 3]) -> DQuat {
    DQuat::from_euler(
        EulerRot::XYZ,
        v[0].to_radians(),
        v[1].to_radians(),
        v[2].to_radians(),
    )
}

fn finite3(v: [f64; 3]) -> bool {
    v.iter().all(|x| x.is_finite())
}

impl Document {
    pub fn apply(&mut self, op: Op) -> Result<Vec<String>> {
        let backup = (self.json.clone(), self.bin.clone());
        let result = self.apply_inner(&op);
        match result {
            Ok(warnings) => {
                self.log(op);
                Ok(warnings)
            }
            Err(e) => {
                self.json = backup.0;
                self.bin = backup.1;
                Err(e)
            }
        }
    }

    pub fn apply_all(&mut self, ops: Vec<Op>) -> Result<Vec<String>> {
        let backup = self.clone();
        let mut warnings = Vec::new();
        for (k, op) in ops.into_iter().enumerate() {
            match self.apply(op) {
                Ok(w) => warnings.extend(w),
                Err(e) => {
                    *self = backup;
                    return Err(AnimError::InvalidOp(format!(
                        "operation #{} failed, nothing was applied: {e}",
                        k + 1
                    )));
                }
            }
        }
        Ok(warnings)
    }

    fn log(&mut self, op: Op) {
        match &op {
            Op::Clip { name, .. } => {
                self.ops.retain(|o| !matches!(o, Op::Clip { name: n, .. } | Op::RemoveClip { name: n } if n == name));
            }
            Op::RemoveClip { name } => {
                let before = self.ops.len();
                self.ops
                    .retain(|o| !matches!(o, Op::Clip { name: n, .. } if n == name));
                if self.ops.len() < before {
                    return;
                }
            }
            _ => {}
        }
        self.ops.push(op);
    }

    fn apply_inner(&mut self, op: &Op) -> Result<Vec<String>> {
        match op {
            Op::SetPivot {
                part,
                anchor,
                at,
                offset,
            } => self.set_pivot(part, *anchor, *at, *offset),
            Op::Parent { part, parent } => self.reparent(part, parent.as_deref()),
            Op::Clip {
                name,
                looping,
                duration,
                tracks,
            } => self.add_clip(name, *looping, *duration, tracks),
            Op::RemoveClip { name } => Ok(self.remove_clip(name)),
        }
    }

    fn refuse_if_animated(&self, node: usize, action: &str) -> Result<()> {
        if self.is_skinned_or_joint(node) {
            return Err(AnimError::Unsupported(format!(
                "\"{}\" is part of a skin; skinned meshes are not supported yet",
                self.part_name(node)
            )));
        }
        if let Some((clip, path)) = self.animated_channels(node).into_iter().next() {
            return Err(AnimError::InvalidOp(format!(
                "cannot {action} \"{}\": it is animated by clip \"{clip}\" ({path}). Set pivots and parents before creating clips, or remove the clip first",
                self.part_name(node)
            )));
        }
        Ok(())
    }

    fn set_pivot(
        &mut self,
        part: &str,
        anchor: Option<Anchor>,
        at: Option<[f64; 3]>,
        offset: Option<[f64; 3]>,
    ) -> Result<Vec<String>> {
        let node = self.find_part(part)?;
        let target = match (at, anchor) {
            (Some(_), Some(_)) => {
                return Err(AnimError::InvalidOp(
                    "give either `at` or `anchor`, not both".into(),
                ));
            }
            (Some(p), None) => {
                if !finite3(p) {
                    return Err(AnimError::InvalidOp(
                        "`at` must contain finite numbers".into(),
                    ));
                }
                DVec3::from_array(p)
            }
            (None, anchor) => {
                let bounds = self.part_bounds(node)?.ok_or_else(|| {
                    AnimError::InvalidOp(format!(
                        "\"{part}\" has no geometry to anchor on; give an explicit `at` point"
                    ))
                })?;
                anchor_point(&bounds, anchor.unwrap_or(Anchor::Center))
            }
        };
        let target = target + offset.map(DVec3::from_array).unwrap_or(DVec3::ZERO);
        let world = self.world_matrix(node);
        if world.determinant().abs() < 1e-12 {
            return Err(AnimError::Unsupported(format!(
                "\"{part}\" has a degenerate transform (zero scale)"
            )));
        }
        let q = world.inverse().transform_point3(target);
        if q.length() < 1e-6 {
            return Ok(Vec::new());
        }
        self.refuse_if_animated(node, "move the pivot of")?;
        for child in self.children(node) {
            if self
                .animated_channels(child)
                .iter()
                .any(|(_, p)| p == "translation")
            {
                return Err(AnimError::InvalidOp(format!(
                    "cannot move the pivot of \"{part}\": its child \"{}\" has an animated translation",
                    self.part_name(child)
                )));
            }
        }
        if let Some(mesh) = self.ensure_exclusive_mesh(node) {
            let prims = self.primitives(mesh).len();
            for k in 0..prims {
                let Some(acc) = self.primitives(mesh)[k]
                    .pointer("/attributes/POSITION")
                    .and_then(Value::as_u64)
                else {
                    continue;
                };
                let acc = acc as usize;
                let shifted: Vec<DVec3> = self.read_vec3(acc)?.into_iter().map(|p| p - q).collect();
                if self.accessor_users(acc) > 1 {
                    let new_acc = self.append_vec3_accessor(&shifted);
                    self.array_mut("meshes")[mesh]["primitives"][k]["attributes"]["POSITION"] =
                        json!(new_acc);
                } else {
                    self.write_vec3_in_place(acc, &shifted)?;
                }
            }
        }
        let (t, r, s) = self.local_trs(node);
        self.set_local_trs(node, t + r * (s * q), r, s);
        for child in self.children(node) {
            let (ct, cr, cs) = self.local_trs(child);
            self.set_local_trs(child, ct - q, cr, cs);
        }
        Ok(Vec::new())
    }

    fn reparent(&mut self, part: &str, parent: Option<&str>) -> Result<Vec<String>> {
        let child = self.find_part(part)?;
        let parent = parent.map(|p| self.find_part(p)).transpose()?;
        // Scenes that show the part (as a root, or through its top ancestor): moved to the root,
        // it must stay in those scenes, not jump to the default one.
        let scenes = self.scenes_showing(child);
        let is_root = self.parents()[child].is_none() && !scenes.is_empty();
        if self.parents()[child] == parent && (parent.is_some() || is_root) {
            return Ok(Vec::new());
        }
        self.refuse_if_animated(child, "reparent")?;
        let parent_world = match parent {
            Some(p) if p == child => {
                return Err(AnimError::InvalidOp(format!(
                    "\"{part}\" cannot be its own parent"
                )));
            }
            Some(p) if self.is_descendant(p, child) => {
                return Err(AnimError::InvalidOp(format!(
                    "\"{}\" is already inside \"{part}\"; that would create a cycle",
                    self.part_name(p)
                )));
            }
            Some(p) => self.world_matrix(p),
            None => DMat4::IDENTITY,
        };
        if parent_world.determinant().abs() < 1e-12 {
            return Err(AnimError::Unsupported(
                "the new parent has a degenerate transform (zero scale)".into(),
            ));
        }
        let child_world = self.world_matrix(child);
        let local = parent_world.inverse() * child_world;
        let (s, r, t) = local.to_scale_rotation_translation();
        let rebuilt = DMat4::from_scale_rotation_translation(s, r, t);
        let scale = local
            .to_cols_array()
            .iter()
            .fold(1.0f64, |m, v| m.max(v.abs()));
        if !rebuilt.abs_diff_eq(local, 1e-6 * scale) {
            return Err(AnimError::Unsupported(format!(
                "parenting \"{part}\" there would need a shear (non-uniform scale on the parent combined with a rotation)"
            )));
        }
        self.detach(child);
        match parent {
            Some(p) => {
                let node = self.node_mut(p);
                if !node["children"].is_array() {
                    node["children"] = json!([]);
                }
                if let Some(children) = node["children"].as_array_mut() {
                    children.push(json!(child));
                }
            }
            None if scenes.is_empty() => self.scene_roots_mut().push(json!(child)),
            None => {
                for s in scenes {
                    let scene = &mut self.array_mut("scenes")[s];
                    if !scene["nodes"].is_array() {
                        scene["nodes"] = json!([]);
                    }
                    if let Some(nodes) = scene["nodes"].as_array_mut() {
                        nodes.push(json!(child));
                    }
                }
            }
        }
        self.set_local_trs(child, t, r.normalize(), s);
        Ok(Vec::new())
    }

    fn remove_clip(&mut self, name: &str) -> Vec<String> {
        match self.find_animation(name) {
            Some(i) => {
                self.array_mut("animations").remove(i);
                if self.array("animations").is_empty()
                    && let Some(obj) = self.json.as_object_mut()
                {
                    obj.remove("animations");
                }
                Vec::new()
            }
            None => vec![format!("clip \"{name}\" did not exist")],
        }
    }

    fn add_clip(
        &mut self,
        name: &str,
        looping: bool,
        duration: Option<f64>,
        tracks: &[Track],
    ) -> Result<Vec<String>> {
        if name.trim().is_empty() {
            return Err(AnimError::InvalidOp("a clip needs a name".into()));
        }
        if tracks.is_empty() {
            return Err(AnimError::InvalidOp(format!(
                "clip \"{name}\" has no tracks"
            )));
        }
        let mut resolved = Vec::new();
        for track in tracks {
            let node = self.find_part(&track.part)?;
            if self.is_skinned_or_joint(node) {
                return Err(AnimError::Unsupported(format!(
                    "\"{}\" is part of a skin; skinned meshes are not supported yet",
                    track.part
                )));
            }
            if resolved
                .iter()
                .any(|(n, t): &(usize, &Track)| *n == node && t.channel == track.channel)
            {
                return Err(AnimError::InvalidOp(format!(
                    "clip \"{name}\" animates the {} of \"{}\" twice; merge those keys into one track",
                    track.channel.gltf_path(),
                    track.part
                )));
            }
            if track.keys.is_empty() {
                return Err(AnimError::InvalidOp(format!(
                    "track {} of \"{}\" has no keys",
                    track.channel.gltf_path(),
                    track.part
                )));
            }
            for key in &track.keys {
                if !key.t.is_finite() || key.t < 0.0 || !finite3(key.v) {
                    return Err(AnimError::InvalidOp(format!(
                        "track {} of \"{}\": key times must be >= 0 and values finite",
                        track.channel.gltf_path(),
                        track.part
                    )));
                }
            }
            resolved.push((node, track));
        }
        let last_key = resolved
            .iter()
            .flat_map(|(_, t)| t.keys.iter().map(|k| k.t))
            .fold(0.0f64, f64::max);
        let duration = duration.unwrap_or(last_key);
        if !duration.is_finite() || duration <= 0.0 {
            return Err(AnimError::InvalidOp(format!(
                "clip \"{name}\" needs a duration > 0 (or keys after t = 0)"
            )));
        }
        if duration + 1e-9 < last_key {
            return Err(AnimError::InvalidOp(format!(
                "clip \"{name}\": duration {duration} is shorter than its last key ({last_key})"
            )));
        }

        let mut warnings = Vec::new();
        let mut samplers = Vec::new();
        let mut channels = Vec::new();
        for (node, track) in resolved {
            let mut keys = track.keys.clone();
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            if keys.windows(2).any(|w| (w[1].t - w[0].t).abs() < 1e-6) {
                return Err(AnimError::InvalidOp(format!(
                    "track {} of \"{}\" has two keys at the same time",
                    track.channel.gltf_path(),
                    track.part
                )));
            }
            if track.channel == Channel::Rotation && track.interpolation == Interpolation::Linear {
                keys = subdivide_rotation(&keys);
            }
            if let Some(last) = keys.last().cloned()
                && duration - last.t > 1e-6
            {
                keys.push(Key {
                    t: duration,
                    v: last.v,
                });
            }
            let (rest_t, rest_r, rest_s) = self.local_trs(node);
            let times: Vec<f32> = keys.iter().map(|k| k.t as f32).collect();
            let (values, ty, first_last_differ) = match track.channel {
                Channel::Translation | Channel::Scale => {
                    let points: Vec<DVec3> = keys
                        .iter()
                        .map(|k| {
                            let v = DVec3::from_array(k.v);
                            match (track.channel, track.mode) {
                                (Channel::Translation, Mode::Relative) => rest_t + v,
                                (Channel::Scale, Mode::Relative) => rest_s * v,
                                _ => v,
                            }
                        })
                        .collect();
                    let differ = points
                        .first()
                        .zip(points.last())
                        .is_some_and(|(a, b)| !a.abs_diff_eq(*b, 1e-5));
                    (
                        points
                            .iter()
                            .flat_map(|p| [p.x as f32, p.y as f32, p.z as f32])
                            .collect::<Vec<f32>>(),
                        "VEC3",
                        differ,
                    )
                }
                Channel::Rotation => {
                    let mut quats: Vec<DQuat> = Vec::with_capacity(keys.len());
                    for k in &keys {
                        let q = match track.mode {
                            Mode::Relative => rest_r * euler_deg(k.v),
                            Mode::Absolute => euler_deg(k.v),
                        }
                        .normalize();
                        let q = match quats.last() {
                            Some(prev) if prev.dot(q) < 0.0 => -q,
                            _ => q,
                        };
                        quats.push(q);
                    }
                    let differ = quats
                        .first()
                        .zip(quats.last())
                        .is_some_and(|(a, b)| a.angle_between(*b).to_degrees() > 0.05);
                    (
                        quats
                            .iter()
                            .flat_map(|q| [q.x as f32, q.y as f32, q.z as f32, q.w as f32])
                            .collect(),
                        "VEC4",
                        differ,
                    )
                }
            };
            if looping && first_last_differ {
                warnings.push(format!(
                    "clip \"{name}\" loops but the {} of \"{}\" ends at a different value than it starts: it will jump at each loop",
                    track.channel.gltf_path(),
                    track.part
                ));
            }
            let t_min = times.first().copied().unwrap_or(0.0);
            let t_max = times.last().copied().unwrap_or(0.0);
            let input = self.append_accessor(
                &times,
                "SCALAR",
                times.len(),
                Some((vec![t_min], vec![t_max])),
            );
            let output = self.append_accessor(&values, ty, keys.len(), None);
            samplers.push(json!({
                "input": input,
                "output": output,
                "interpolation": match track.interpolation { Interpolation::Linear => "LINEAR", Interpolation::Step => "STEP" },
            }));
            channels.push(json!({ "sampler": samplers.len() - 1, "target": { "node": node, "path": track.channel.gltf_path() } }));
        }
        let animation = json!({
            "name": name,
            "channels": channels,
            "samplers": samplers,
            "extras": { "loop": looping, "duration": duration },
        });
        match self.find_animation(name) {
            Some(i) => self.array_mut("animations")[i] = animation,
            None => self.array_mut("animations").push(animation),
        }
        Ok(warnings)
    }
}

/// Largest angle, in degrees, that a slerped segment may stray from the XYZ Euler path the keys
/// describe before it is split.
const EULER_PATH_TOLERANCE_DEG: f64 = 1.0;
const MAX_STEPS_PER_SEGMENT: usize = 64;

fn lerp3(a: [f64; 3], b: [f64; 3], f: f64) -> [f64; 3] {
    [0, 1, 2].map(|c| a[c] + (b[c] - a[c]) * f)
}

/// How far (degrees) `steps` equal slerped sub-segments stray from the Euler path `a` -> `b`.
/// A constant rest rotation multiplied on the left changes nothing, so this holds for both modes.
fn euler_path_deviation(a: [f64; 3], b: [f64; 3], steps: usize) -> f64 {
    let mut worst = 0.0f64;
    for s in 0..steps {
        let (f0, f1) = (s as f64 / steps as f64, (s + 1) as f64 / steps as f64);
        let (q0, q1) = (euler_deg(lerp3(a, b, f0)), euler_deg(lerp3(a, b, f1)));
        for k in [0.25, 0.5, 0.75] {
            let played = q0.slerp(q1, k);
            let wanted = euler_deg(lerp3(a, b, f0 + (f1 - f0) * k));
            worst = worst.max(played.angle_between(wanted).to_degrees());
        }
    }
    worst
}

/// Number of sub-segments between two rotation keys: at most 90 degrees per axis (so a full turn
/// does not collapse into the short way round) and, when several axes change together, enough
/// for the slerp to follow the Euler path within `EULER_PATH_TOLERANCE_DEG`.
fn rotation_steps(a: [f64; 3], b: [f64; 3]) -> usize {
    let deltas = [0, 1, 2].map(|c| (b[c] - a[c]).abs());
    let largest = deltas.iter().copied().fold(0.0f64, f64::max);
    let mut steps = ((largest / 90.0).ceil() as usize).max(1);
    if deltas.iter().filter(|d| **d > 1e-9).count() >= 2 {
        while steps < MAX_STEPS_PER_SEGMENT
            && euler_path_deviation(a, b, steps) > EULER_PATH_TOLERANCE_DEG
        {
            steps += 1;
        }
    }
    steps
}

fn subdivide_rotation(keys: &[Key]) -> Vec<Key> {
    let mut out = Vec::with_capacity(keys.len());
    for (i, key) in keys.iter().enumerate() {
        if i > 0 {
            let prev = &keys[i - 1];
            let steps = rotation_steps(prev.v, key.v);
            for s in 1..steps {
                let f = s as f64 / steps as f64;
                out.push(Key {
                    t: prev.t + (key.t - prev.t) * f,
                    v: lerp3(prev.v, key.v, f),
                });
            }
        }
        out.push(key.clone());
    }
    out
}
