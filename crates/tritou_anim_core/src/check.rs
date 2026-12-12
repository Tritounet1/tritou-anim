use std::collections::BTreeMap;

use glam::{DMat4, DVec3};
use serde::Serialize;

use crate::document::{Aabb, Document};
use crate::error::Result;

#[derive(Serialize, Debug, Clone)]
pub struct Collision {
    pub parts: [String; 2],
    pub first_time: f64,
    pub worst_time: f64,
    pub depth: f64,
}

#[derive(Serialize, Debug, Clone)]
pub struct BelowGround {
    pub part: String,
    pub first_time: f64,
    pub worst_time: f64,
    pub depth: f64,
}

#[derive(Serialize, Debug, Clone)]
pub struct CheckReport {
    pub clip: String,
    pub duration: f64,
    pub samples: usize,
    pub tolerance: f64,
    pub collisions: Vec<Collision>,
    pub below_ground: Vec<BelowGround>,
    pub method: &'static str,
}

struct Body {
    node: usize,
    local: Vec<DVec3>,
}

fn r4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

/// Overlap depth of two point sets along 15 candidate separating axes: world X/Y/Z, the frame
/// axes of both parts and their cross products. This is the oriented-bounding-box test, not a
/// convex-hull one: parts separated only along another direction still overlap here.
fn penetration(a: &[DVec3], b: &[DVec3], ma: &DMat4, mb: &DMat4) -> f64 {
    let mut axes: Vec<DVec3> = vec![DVec3::X, DVec3::Y, DVec3::Z];
    let ua = [
        ma.x_axis.truncate(),
        ma.y_axis.truncate(),
        ma.z_axis.truncate(),
    ];
    let ub = [
        mb.x_axis.truncate(),
        mb.y_axis.truncate(),
        mb.z_axis.truncate(),
    ];
    axes.extend(ua);
    axes.extend(ub);
    for x in ua {
        for y in ub {
            axes.push(x.cross(y));
        }
    }
    let mut depth = f64::INFINITY;
    for axis in axes {
        let Some(l) = axis.try_normalize() else {
            continue;
        };
        let (mut a0, mut a1, mut b0, mut b1) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        for p in a {
            let d = p.dot(l);
            a0 = a0.min(d);
            a1 = a1.max(d);
        }
        for p in b {
            let d = p.dot(l);
            b0 = b0.min(d);
            b1 = b1.max(d);
        }
        let overlap = a1.min(b1) - a0.max(b0);
        if overlap <= 0.0 {
            return 0.0;
        }
        depth = depth.min(overlap);
    }
    if depth.is_finite() { depth } else { 0.0 }
}

fn relative_changed(rest: &[DMat4], now: &[DMat4], a: usize, b: usize) -> bool {
    let r0 = rest[a].inverse() * rest[b];
    let r1 = now[a].inverse() * now[b];
    !r0.abs_diff_eq(r1, 1e-6)
}

impl Document {
    pub fn check_clip(&self, name: &str, samples: usize) -> Result<CheckReport> {
        let sampler = self.clip_sampler(name)?;
        let samples = samples.clamp(2, 240);
        let bodies: Vec<Body> = self
            .geometry()
            .into_iter()
            .map(|(node, parts)| Body {
                node,
                local: parts.into_iter().flat_map(|p| p.positions).collect(),
            })
            .filter(|b| !b.local.is_empty())
            .collect();
        let rest = self.pose_worlds(None, 0.0);
        let world = |b: &Body, m: &[DMat4]| -> Vec<DVec3> {
            b.local
                .iter()
                .map(|p| m[b.node].transform_point3(*p))
                .collect()
        };
        let rest_points: Vec<Vec<DVec3>> = bodies.iter().map(|b| world(b, &rest)).collect();
        let mut model = Aabb::empty();
        for p in rest_points.iter().flatten() {
            model.add(*p);
        }
        let size = (model.max - model.min).length().max(1e-3);
        let tolerance = size * 0.01;
        let ground = model.min.y;
        let mut rest_depth: BTreeMap<(usize, usize), f64> = BTreeMap::new();
        let mut collisions: BTreeMap<(usize, usize), Collision> = BTreeMap::new();
        let mut below: BTreeMap<usize, BelowGround> = BTreeMap::new();
        for k in 0..samples {
            let t = sampler.duration * k as f64 / (samples - 1) as f64;
            let now = self.pose_worlds(Some(&sampler), t);
            let points: Vec<Vec<DVec3>> = bodies.iter().map(|b| world(b, &now)).collect();
            for (i, b) in bodies.iter().enumerate() {
                let low = points[i].iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
                let rest_low = rest_points[i]
                    .iter()
                    .map(|p| p.y)
                    .fold(f64::INFINITY, f64::min);
                let depth = ground.min(rest_low) - low;
                if depth > tolerance {
                    let e = below.entry(i).or_insert(BelowGround {
                        part: self.part_name(b.node),
                        first_time: r4(t),
                        worst_time: r4(t),
                        depth: 0.0,
                    });
                    if depth > e.depth {
                        e.depth = r4(depth);
                        e.worst_time = r4(t);
                    }
                }
            }
            for i in 0..bodies.len() {
                for j in i + 1..bodies.len() {
                    let (na, nb) = (bodies[i].node, bodies[j].node);
                    if !relative_changed(&rest, &now, na, nb) {
                        continue;
                    }
                    let base = *rest_depth.entry((i, j)).or_insert_with(|| {
                        penetration(&rest_points[i], &rest_points[j], &rest[na], &rest[nb])
                    });
                    let depth = penetration(&points[i], &points[j], &now[na], &now[nb]) - base;
                    if depth > tolerance {
                        let e = collisions.entry((i, j)).or_insert(Collision {
                            parts: [self.part_name(na), self.part_name(nb)],
                            first_time: r4(t),
                            worst_time: r4(t),
                            depth: 0.0,
                        });
                        if depth > e.depth {
                            e.depth = r4(depth);
                            e.worst_time = r4(t);
                        }
                    }
                }
            }
        }
        let mut collisions: Vec<Collision> = collisions.into_values().collect();
        collisions.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        let mut below_ground: Vec<BelowGround> = below.into_values().collect();
        below_ground.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        Ok(CheckReport {
            clip: name.to_string(),
            duration: r4(sampler.duration),
            samples,
            tolerance: r4(tolerance),
            collisions,
            below_ground,
            method: "Box overlap of each pair of parts that move relative to each other: a separating-axis test on 15 axes only (world X/Y/Z, each part's own X/Y/Z and their cross products), i.e. roughly their oriented bounding boxes, coarser than their convex hulls. Compared with the rest pose (overlap already present at rest is ignored). Thin, diagonal or concave parts can be reported without touching, so a reported pair is a candidate to look at in the preview, not a proof.",
        })
    }
}
