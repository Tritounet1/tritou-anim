use glam::{DVec3, EulerRot};
use serde::Serialize;
use serde_json::Value;

use crate::document::{Aabb, Document};

#[derive(Serialize, Debug, Clone)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub center: [f64; 3],
    pub size: [f64; 3],
}

#[derive(Serialize, Debug, Clone)]
pub struct LocalTransform {
    pub translation: [f64; 3],
    pub rotation_deg: [f64; 3],
    pub scale: [f64; 3],
}

#[derive(Serialize, Debug, Clone)]
pub struct PartInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<String>,
    pub pivot: [f64; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    pub triangles: usize,
    pub local: LocalTransform,
}

#[derive(Serialize, Debug, Clone)]
pub struct TrackInfo {
    pub part: String,
    pub channel: String,
    pub interpolation: String,
    pub keys: usize,
}

#[derive(Serialize, Debug, Clone)]
pub struct ClipInfo {
    pub name: String,
    pub duration: f64,
    #[serde(rename = "loop")]
    pub looping: bool,
    pub tracks: Vec<TrackInfo>,
}

#[derive(Serialize, Debug, Clone)]
pub struct Inspection {
    pub conventions: &'static str,
    pub parts: Vec<PartInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_bounds: Option<Bounds>,
    pub clips: Vec<ClipInfo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn r4(v: f64) -> f64 {
    let r = (v * 10_000.0).round() / 10_000.0;
    if r == 0.0 { 0.0 } else { r }
}

fn arr(v: DVec3) -> [f64; 3] {
    [r4(v.x), r4(v.y), r4(v.z)]
}

fn bounds(b: &Aabb) -> Bounds {
    Bounds {
        min: arr(b.min),
        max: arr(b.max),
        center: arr(b.center()),
        size: arr(b.max - b.min),
    }
}

impl Document {
    pub fn inspect(&self) -> Inspection {
        let parents = self.parents();
        let mut model: Option<Aabb> = None;
        let parts = (0..self.node_count())
            .map(|i| {
                let world = self.world_matrix(i);
                let b = self.part_bounds(i).ok().flatten();
                if let Some(b) = b {
                    model = Some(match model {
                        Some(m) => m.union(&b),
                        None => b,
                    });
                }
                let (t, r, s) = self.local_trs(i);
                let (x, y, z) = r.to_euler(EulerRot::XYZ);
                PartInfo {
                    name: self.part_name(i),
                    parent: parents[i].map(|p| self.part_name(p)),
                    children: self
                        .children(i)
                        .into_iter()
                        .map(|c| self.part_name(c))
                        .collect(),
                    pivot: arr(world.transform_point3(DVec3::ZERO)),
                    bounds: b.as_ref().map(bounds),
                    triangles: self.triangle_count(i),
                    local: LocalTransform {
                        translation: arr(t),
                        rotation_deg: arr(DVec3::new(
                            x.to_degrees(),
                            y.to_degrees(),
                            z.to_degrees(),
                        )),
                        scale: arr(s),
                    },
                }
            })
            .collect();
        Inspection {
            conventions: "glTF: +Y up, metres, right-handed. Positions, pivots and bounds are in world space. local (and clip translation keys) are in the parent's frame; rotation_deg is XYZ Euler.",
            parts,
            model_bounds: model.as_ref().map(bounds),
            clips: self.clips(),
            warnings: self.load_warnings.clone(),
        }
    }

    fn clips(&self) -> Vec<ClipInfo> {
        self.array("animations")
            .iter()
            .enumerate()
            .map(|(a, anim)| {
                let samplers = anim
                    .get("samplers")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut duration = anim
                    .pointer("/extras/duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let tracks = anim
                    .get("channels")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|ch| {
                        let sampler = ch
                            .get("sampler")
                            .and_then(Value::as_u64)
                            .and_then(|s| samplers.get(s as usize));
                        let input = sampler.and_then(|s| s.get("input")).and_then(Value::as_u64);
                        let times = input
                            .and_then(|i| self.read_scalars(i as usize).ok())
                            .unwrap_or_default();
                        duration = times.iter().copied().fold(duration, f64::max);
                        TrackInfo {
                            part: ch
                                .pointer("/target/node")
                                .and_then(Value::as_u64)
                                .map(|n| self.part_name(n as usize))
                                .unwrap_or_else(|| "?".into()),
                            channel: ch
                                .pointer("/target/path")
                                .and_then(Value::as_str)
                                .unwrap_or("?")
                                .to_string(),
                            interpolation: sampler
                                .and_then(|s| s.get("interpolation"))
                                .and_then(Value::as_str)
                                .unwrap_or("LINEAR")
                                .to_lowercase(),
                            keys: times.len(),
                        }
                    })
                    .collect();
                ClipInfo {
                    name: anim
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or(format!("animation_{a}")),
                    duration: r4(duration),
                    looping: anim
                        .pointer("/extras/loop")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    tracks,
                }
            })
            .collect()
    }
}
