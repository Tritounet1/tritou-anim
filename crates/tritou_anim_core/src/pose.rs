use glam::{DMat4, DQuat, DVec3};
use serde_json::Value;

use crate::document::Document;
use crate::error::{AnimError, Result};

#[derive(Clone, Copy, PartialEq)]
enum Path {
    Translation,
    Rotation,
    Scale,
}

enum Values {
    Vec3(Vec<DVec3>),
    Quat(Vec<DQuat>),
}

struct Sampler {
    node: usize,
    path: Path,
    times: Vec<f64>,
    values: Values,
    step: bool,
    cubic: bool,
}

pub(crate) struct ClipSampler {
    samplers: Vec<Sampler>,
    pub(crate) duration: f64,
}

fn segment(times: &[f64], t: f64) -> (usize, usize, f64) {
    if times.is_empty() || t <= times[0] {
        return (0, 0, 0.0);
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return (last, last, 0.0);
    }
    let k = times.partition_point(|&x| x <= t).saturating_sub(1);
    let span = times[k + 1] - times[k];
    let f = if span > 0.0 {
        (t - times[k]) / span
    } else {
        0.0
    };
    (k, k + 1, f)
}

impl Sampler {
    fn value_index(&self, k: usize) -> usize {
        if self.cubic { k * 3 + 1 } else { k }
    }

    fn sample_vec3(&self, v: &[DVec3], t: f64) -> DVec3 {
        let (a, b, f) = segment(&self.times, t);
        let va = v.get(self.value_index(a)).copied().unwrap_or(DVec3::ZERO);
        let vb = v.get(self.value_index(b)).copied().unwrap_or(va);
        if self.step { va } else { va.lerp(vb, f) }
    }

    fn sample_quat(&self, v: &[DQuat], t: f64) -> DQuat {
        let (a, b, f) = segment(&self.times, t);
        let qa = v
            .get(self.value_index(a))
            .copied()
            .unwrap_or(DQuat::IDENTITY);
        let qb = v.get(self.value_index(b)).copied().unwrap_or(qa);
        if self.step {
            qa
        } else {
            qa.slerp(qb, f).normalize()
        }
    }
}

impl Document {
    pub fn clip_names(&self) -> Vec<String> {
        self.array("animations")
            .iter()
            .enumerate()
            .map(|(a, anim)| {
                anim.get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or(format!("animation_{a}"))
            })
            .collect()
    }

    pub(crate) fn clip_sampler(&self, name: &str) -> Result<ClipSampler> {
        let names = self.clip_names();
        let index = names.iter().position(|n| n == name).ok_or_else(|| {
            AnimError::InvalidOp(format!(
                "no clip named \"{name}\" (clips: {})",
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            ))
        })?;
        let anim = &self.array("animations")[index];
        let samplers_json = anim
            .get("samplers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut duration = anim
            .pointer("/extras/duration")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let mut samplers = Vec::new();
        for ch in anim
            .get("channels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(node) = ch.pointer("/target/node").and_then(Value::as_u64) else {
                continue;
            };
            let path = match ch.pointer("/target/path").and_then(Value::as_str) {
                Some("translation") => Path::Translation,
                Some("rotation") => Path::Rotation,
                Some("scale") => Path::Scale,
                _ => continue,
            };
            let Some(s) = ch
                .get("sampler")
                .and_then(Value::as_u64)
                .and_then(|i| samplers_json.get(i as usize))
            else {
                continue;
            };
            let (Some(input), Some(output)) = (
                s.get("input").and_then(Value::as_u64),
                s.get("output").and_then(Value::as_u64),
            ) else {
                continue;
            };
            let interpolation = s
                .get("interpolation")
                .and_then(Value::as_str)
                .unwrap_or("LINEAR");
            let times = self.read_scalars(input as usize)?;
            if let Some(&last) = times.last() {
                duration = duration.max(last);
            }
            let values = match path {
                Path::Rotation => Values::Quat(
                    self.read_vec4(output as usize)?
                        .into_iter()
                        .map(|q| DQuat::from_xyzw(q[0], q[1], q[2], q[3]).normalize())
                        .collect(),
                ),
                _ => Values::Vec3(self.read_vec3(output as usize)?),
            };
            samplers.push(Sampler {
                node: node as usize,
                path,
                times,
                values,
                step: interpolation == "STEP",
                cubic: interpolation == "CUBICSPLINE",
            });
        }
        Ok(ClipSampler { samplers, duration })
    }

    pub(crate) fn rest_locals(&self) -> Vec<(DVec3, DQuat, DVec3)> {
        (0..self.node_count()).map(|i| self.local_trs(i)).collect()
    }

    pub(crate) fn pose_worlds(&self, clip: Option<&ClipSampler>, t: f64) -> Vec<DMat4> {
        let mut locals = self.rest_locals();
        if let Some(clip) = clip {
            for s in &clip.samplers {
                let Some(local) = locals.get_mut(s.node) else {
                    continue;
                };
                match (&s.values, s.path) {
                    (Values::Quat(v), _) => local.1 = s.sample_quat(v, t),
                    (Values::Vec3(v), Path::Translation) => local.0 = s.sample_vec3(v, t),
                    (Values::Vec3(v), Path::Scale) => local.2 = s.sample_vec3(v, t),
                    (Values::Vec3(_), Path::Rotation) => {}
                }
            }
        }
        let parents = self.parents();
        let mut worlds: Vec<Option<DMat4>> = vec![None; locals.len()];
        fn resolve(
            i: usize,
            parents: &[Option<usize>],
            locals: &[(DVec3, DQuat, DVec3)],
            worlds: &mut Vec<Option<DMat4>>,
            depth: usize,
        ) -> DMat4 {
            if let Some(m) = worlds[i] {
                return m;
            }
            let (t, r, s) = locals[i];
            let local = DMat4::from_scale_rotation_translation(s, r, t);
            let m = match parents[i] {
                Some(p) if depth < parents.len() => {
                    resolve(p, parents, locals, worlds, depth + 1) * local
                }
                _ => local,
            };
            worlds[i] = Some(m);
            m
        }
        (0..locals.len())
            .map(|i| resolve(i, &parents, &locals, &mut worlds, 0))
            .collect()
    }
}
