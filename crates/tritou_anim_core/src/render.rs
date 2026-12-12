use glam::{DMat4, DVec3};

use crate::document::{Aabb, Document, MeshPart};
use crate::error::{AnimError, Result};
use crate::pose::ClipSampler;

#[derive(Clone, Debug)]
pub struct RenderOptions {
    pub frame_width: u32,
    pub frame_height: u32,
    pub columns: u32,
    /// Degrees around +Y; the camera looks from direction `(cos a, 0, -sin a)`. For a model
    /// facing +Z: -90 = front, 90 = back, 0 = from +X, 180 = from -X. Default -60 (three-quarter
    /// front view from the +X side).
    pub azimuth: f64,
    /// Degrees above the horizon: 0 = level, 90 = top view.
    pub elevation: f64,
    pub zoom: f64,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            frame_width: 360,
            frame_height: 270,
            columns: 3,
            azimuth: -60.0,
            elevation: 25.0,
            zoom: 1.0,
        }
    }
}

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl Image {
    pub fn to_png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        if let Ok(mut writer) = encoder.write_header() {
            let _ = writer.write_image_data(&self.rgb);
        }
        out
    }
}

struct Tri {
    p: [DVec3; 3],
    color: [f64; 3],
}

const SUPERSAMPLE: usize = 2;

impl Document {
    pub fn sample_times(&self, clip: Option<&str>, frames: usize) -> Result<Vec<f64>> {
        let frames = frames.clamp(1, 24);
        let Some(name) = clip else {
            return Ok(vec![0.0]);
        };
        let sampler = self.clip_sampler(name)?;
        let looping = self.clip_loops(name);
        let d = sampler.duration;
        if frames == 1 || d <= 0.0 {
            return Ok(vec![0.0]);
        }
        let steps = if looping { frames } else { frames - 1 };
        Ok((0..frames).map(|k| d * k as f64 / steps as f64).collect())
    }

    pub(crate) fn clip_loops(&self, name: &str) -> bool {
        self.array("animations")
            .iter()
            .find(|a| a.get("name").and_then(|n| n.as_str()) == Some(name))
            .and_then(|a| a.pointer("/extras/loop"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }

    pub(crate) fn geometry(&self) -> Vec<(usize, Vec<MeshPart>)> {
        (0..self.node_count())
            .filter_map(|i| self.mesh_of(i).map(|m| (i, self.mesh_geometry(m))))
            .filter(|(_, g)| !g.is_empty())
            .collect()
    }

    pub fn render(&self, clip: Option<&str>, times: &[f64], opts: &RenderOptions) -> Result<Image> {
        if times.is_empty() {
            return Err(AnimError::InvalidOp("no time to render".into()));
        }
        let sampler: Option<ClipSampler> = clip.map(|c| self.clip_sampler(c)).transpose()?;
        let geometry = self.geometry();
        let rest = self.pose_worlds(None, 0.0);
        let mut ground = f64::INFINITY;
        for (node, parts) in &geometry {
            for part in parts {
                for p in &part.positions {
                    ground = ground.min(rest[*node].transform_point3(*p).y);
                }
            }
        }
        let frames: Vec<Vec<Tri>> = times
            .iter()
            .map(|&t| triangles(&geometry, &self.pose_worlds(sampler.as_ref(), t)))
            .collect();
        let mut bounds = Aabb::empty();
        for tri in frames.iter().flatten() {
            for p in tri.p {
                bounds.add(p);
            }
        }
        if !bounds.is_valid() {
            return Err(AnimError::InvalidOp(
                "the model has no triangle to render".into(),
            ));
        }
        if !ground.is_finite() {
            ground = bounds.min.y;
        }
        let camera = Camera::new(&bounds, opts);
        let columns = opts.columns.clamp(1, 8).min(times.len() as u32);
        let rows = (times.len() as u32).div_ceil(columns);
        let (fw, fh) = (
            opts.frame_width.clamp(64, 1600),
            opts.frame_height.clamp(48, 1200),
        );
        let gap = 2u32;
        let width = columns * fw + (columns - 1) * gap;
        let height = rows * fh + (rows - 1) * gap;
        let mut rgb = vec![40u8; (width * height * 3) as usize];
        let floor = floor_tris(&bounds, ground);
        for (k, tris) in frames.iter().enumerate() {
            let frame = draw(&camera, fw as usize, fh as usize, &floor, tris);
            let (cx, cy) = (k as u32 % columns, k as u32 / columns);
            let (ox, oy) = (cx * (fw + gap), cy * (fh + gap));
            let mut frame = frame;
            if clip.is_some() {
                label(&mut frame, fw as usize, &format!("t={:.2}s", times[k]));
            }
            for y in 0..fh {
                let src = (y * fw * 3) as usize;
                let dst = (((oy + y) * width + ox) * 3) as usize;
                rgb[dst..dst + (fw * 3) as usize]
                    .copy_from_slice(&frame[src..src + (fw * 3) as usize]);
            }
        }
        Ok(Image { width, height, rgb })
    }
}

fn triangles(geometry: &[(usize, Vec<MeshPart>)], worlds: &[DMat4]) -> Vec<Tri> {
    let mut out = Vec::new();
    for (node, parts) in geometry {
        let m = worlds[*node];
        for part in parts {
            let world: Vec<DVec3> = part
                .positions
                .iter()
                .map(|p| m.transform_point3(*p))
                .collect();
            for t in part.indices.as_chunks::<3>().0 {
                let get = |k: u32| world.get(k as usize).copied();
                if let (Some(a), Some(b), Some(c)) = (get(t[0]), get(t[1]), get(t[2])) {
                    out.push(Tri {
                        p: [a, b, c],
                        color: part.color,
                    });
                }
            }
        }
    }
    out
}

fn floor_tris(bounds: &Aabb, ground: f64) -> Vec<Tri> {
    let c = bounds.center();
    let r = (bounds.max - bounds.min).length().max(0.1) * 1.2;
    let n = 8;
    let step = 2.0 * r / n as f64;
    let mut out = Vec::new();
    for i in 0..n {
        for j in 0..n {
            let x0 = c.x - r + i as f64 * step;
            let z0 = c.z - r + j as f64 * step;
            let shade = if (i + j) % 2 == 0 { 0.30 } else { 0.26 };
            let color = [shade, shade * 1.03, shade * 0.95];
            let p = |x: f64, z: f64| DVec3::new(x, ground, z);
            let (a, b, cc, d) = (
                p(x0, z0),
                p(x0 + step, z0),
                p(x0 + step, z0 + step),
                p(x0, z0 + step),
            );
            out.push(Tri {
                p: [a, b, cc],
                color,
            });
            out.push(Tri {
                p: [a, cc, d],
                color,
            });
        }
    }
    out
}

struct Camera {
    eye: DVec3,
    forward: DVec3,
    right: DVec3,
    up: DVec3,
    focal: f64,
}

impl Camera {
    fn new(bounds: &Aabb, opts: &RenderOptions) -> Self {
        let center = bounds.center();
        let radius = ((bounds.max - bounds.min).length() / 2.0).max(1e-4);
        let (a, e) = (
            opts.azimuth.to_radians(),
            opts.elevation.clamp(-89.0, 89.0).to_radians(),
        );
        let dir = DVec3::new(e.cos() * a.cos(), e.sin(), -e.cos() * a.sin());
        let distance = radius * 3.1 / opts.zoom.clamp(0.05, 50.0);
        let eye = center + dir * distance;
        let forward = (center - eye).normalize();
        let right = forward.cross(DVec3::Y).normalize_or(DVec3::X);
        let up = right.cross(forward);
        Self {
            eye,
            forward,
            right,
            up,
            focal: 1.0 / 20f64.to_radians().tan(),
        }
    }

    fn project(&self, p: DVec3, w: f64, h: f64) -> Option<[f64; 3]> {
        let d = p - self.eye;
        let z = d.dot(self.forward);
        if z <= 1e-6 {
            return None;
        }
        let s = self.focal * h / 2.0 / z;
        Some([
            w / 2.0 + d.dot(self.right) * s,
            h / 2.0 - d.dot(self.up) * s,
            z,
        ])
    }
}

fn draw(camera: &Camera, fw: usize, fh: usize, floor: &[Tri], tris: &[Tri]) -> Vec<u8> {
    let (w, h) = (fw * SUPERSAMPLE, fh * SUPERSAMPLE);
    let mut color = vec![[0.0f64; 3]; w * h];
    for y in 0..h {
        let t = y as f64 / h as f64;
        let top = [0.15, 0.17, 0.21];
        let bottom = [0.28, 0.30, 0.34];
        for x in 0..w {
            color[y * w + x] = [0, 1, 2].map(|k| top[k] * (1.0 - t) + bottom[k] * t);
        }
    }
    let mut depth = vec![f64::INFINITY; w * h];
    let l1 = DVec3::new(0.4, 0.8, 0.6).normalize();
    let l2 = DVec3::new(-0.6, 0.4, -0.5).normalize();
    for (k, tri) in floor.iter().chain(tris.iter()).enumerate() {
        let is_floor = k < floor.len();
        let mut n = (tri.p[1] - tri.p[0])
            .cross(tri.p[2] - tri.p[0])
            .normalize_or_zero();
        if n.dot(camera.eye - tri.p[0]) < 0.0 {
            n = -n;
        }
        let s = if is_floor {
            1.0
        } else {
            0.35 + 0.75 * n.dot(l1).max(0.0) + 0.2 * n.dot(l2).max(0.0)
        };
        let shaded = tri.color.map(|c| c * s);
        let (Some(a), Some(b), Some(c)) = (
            camera.project(tri.p[0], w as f64, h as f64),
            camera.project(tri.p[1], w as f64, h as f64),
            camera.project(tri.p[2], w as f64, h as f64),
        ) else {
            continue;
        };
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let x0 = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
        let x1 = (a[0].max(b[0]).max(c[0]).ceil() as i64).min(w as i64 - 1);
        let y0 = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
        let y1 = (a[1].max(b[1]).max(c[1]).ceil() as i64).min(h as i64 - 1);
        if x1 < 0 || y1 < 0 {
            continue;
        }
        let bias = if is_floor { 1e-3 } else { 0.0 };
        for y in y0..=y1 as usize {
            for x in x0..=x1 as usize {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let w0 = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                let w1 = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * a[2] + w1 * b[2] + w2 * c[2] + bias;
                let i = y * w + x;
                if z < depth[i] {
                    depth[i] = z;
                    color[i] = shaded;
                }
            }
        }
    }
    let mut out = vec![0u8; fw * fh * 3];
    for y in 0..fh {
        for x in 0..fw {
            let mut acc = [0.0; 3];
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let c = color[(y * SUPERSAMPLE + sy) * w + x * SUPERSAMPLE + sx];
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                }
            }
            for k in 0..3 {
                let v = acc[k] / (SUPERSAMPLE * SUPERSAMPLE) as f64;
                let v = (v / (1.0 + v * 0.15)).max(0.0).powf(1.0 / 1.6);
                out[(y * fw + x) * 3 + k] = (v * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

fn glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '.' => [0b000, 0b000, 0b000, 0b000, 0b010],
        '=' => [0b000, 0b111, 0b000, 0b111, 0b000],
        't' => [0b010, 0b111, 0b010, 0b010, 0b011],
        's' => [0b000, 0b111, 0b110, 0b011, 0b111],
        '-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        _ => [0; 5],
    }
}

fn label(frame: &mut [u8], fw: usize, text: &str) {
    let scale = 2;
    let (x0, y0) = (6, 6);
    let width = text.chars().count() * 4 * scale + 4;
    let height = 5 * scale + 4;
    for y in y0 - 2..y0 - 2 + height {
        for x in x0 - 2..(x0 - 2 + width).min(fw) {
            let i = (y * fw + x) * 3;
            for k in 0..3 {
                frame[i + k] = (frame[i + k] as u32 * 2 / 5) as u8;
            }
        }
    }
    for (n, c) in text.chars().enumerate() {
        let g = glyph(c);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..3 {
                if bits & (0b100 >> col) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = x0 + (n * 4 + col) * scale + dx;
                        let y = y0 + row * scale + dy;
                        if x < fw {
                            let i = (y * fw + x) * 3;
                            frame[i..i + 3].copy_from_slice(&[240, 240, 240]);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eye_dir(azimuth: f64, elevation: f64) -> DVec3 {
        let bounds = Aabb {
            min: DVec3::splat(-1.0),
            max: DVec3::splat(1.0),
        };
        let opts = RenderOptions {
            azimuth,
            elevation,
            ..RenderOptions::default()
        };
        Camera::new(&bounds, &opts).eye.normalize()
    }

    /// The documented views: models (Forma characters) face +Z.
    #[test]
    fn documented_azimuths_match_the_camera() {
        assert!(eye_dir(-90.0, 0.0).abs_diff_eq(DVec3::Z, 1e-9), "front");
        assert!(eye_dir(90.0, 0.0).abs_diff_eq(-DVec3::Z, 1e-9), "back");
        assert!(eye_dir(0.0, 0.0).abs_diff_eq(DVec3::X, 1e-9), "+X side");
        assert!(eye_dir(180.0, 0.0).abs_diff_eq(-DVec3::X, 1e-9), "-X side");
        assert!(eye_dir(0.0, 89.0).y > 0.99, "top");
        let default = eye_dir(-60.0, 0.0);
        assert!(
            default.z > default.x && default.x > 0.0,
            "three-quarter front from +X"
        );
    }
}
