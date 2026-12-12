use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tritou_anim_core::{Document, Op, RenderOptions};

/// MCP protocol versions this server speaks, newest first. Only the basic `tools` capability is
/// used, which all of them share.
const SUPPORTED_PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The version to answer `initialize` with: the client's if supported, otherwise our newest
/// (the client then decides whether it can go on).
fn negotiate_protocol(requested: Option<&str>) -> &'static str {
    requested
        .and_then(|r| SUPPORTED_PROTOCOLS.iter().copied().find(|v| *v == r))
        .unwrap_or(SUPPORTED_PROTOCOLS[0])
}

const INSTRUCTIONS: &str = "tritou-anim animates existing GLB models (for example Forma exports) by moving parts rigidly. \
Workflow: anim_open a .glb, anim_inspect to read part names, pivots and bounds, then fix pivots (anim_set_pivot) and \
hierarchy (anim_parent) BEFORE creating clips, then anim_clip, then anim_export. \
Conventions: glTF +Y up, metres, right-handed; pivots, `at` points and bounds are world-space, \
but clip key values are local: a translation v is an offset in the PARENT's frame (it turns and scales with a rotated or \
scaled parent; it matches world axes only when no ancestor is rotated or scaled). \
A pivot is the point a part rotates around: a turret pivots at the centre of its base (anchor bottom), a wheel at its centre, \
a door at its hinge edge (anchor min_x/max_x/min_z/max_z, or an explicit `at`). \
Parent parts so they move together: barrel -> turret -> hull, weapon -> arm. Parenting keeps every part where it is. \
Clip keys: t in seconds, v is [x, y, z]; rotation v is XYZ Euler in degrees around the part's own axes. \
mode relative (default) adds v to the rest pose (translation offset, rotation applied after the rest rotation, scale multiplier), \
so [0,0,0] is the rest pose; mode absolute writes v as the local value. \
A full turn is keys 0 -> 360 (large rotations, and keys that turn several axes at once, are subdivided automatically \
so the motion follows the Euler angles in between). For a looping clip the first and last keys \
must match or the part jumps at each loop; set `duration` to hold the last pose until the end. \
Several parts can move in one clip (one track per part and channel). \
After each clip, LOOK at it with anim_preview (a contact sheet of frames across the clip) and run anim_check, \
which lists parts that newly intersect or sink below the ground during the clip; fix and check again. \
Nothing is written to disk until anim_export, which also embeds the replayable operation log (anim_script) in the file.";

fn str_schema(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn vec3_schema(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": description })
}

fn track_schema() -> Value {
    json!({
        "type": "object",
        "required": ["part", "channel", "keys"],
        "additionalProperties": false,
        "properties": {
            "part": str_schema("Part (node) name from anim_inspect."),
            "channel": { "type": "string", "enum": ["rotation", "translation", "scale"] },
            "interpolation": { "type": "string", "enum": ["linear", "step"], "default": "linear" },
            "mode": { "type": "string", "enum": ["relative", "absolute"], "default": "relative" },
            "keys": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "required": ["t", "v"],
                    "additionalProperties": false,
                    "properties": {
                        "t": { "type": "number", "minimum": 0, "description": "Time in seconds." },
                        "v": vec3_schema("[x, y, z]. Rotation: Euler degrees around the part's own axes. Translation: metres in the parent's frame (not world space). Scale: factors.")
                    }
                }
            }
        }
    })
}

fn pivot_properties() -> Value {
    json!({
        "part": str_schema("Part name."),
        "anchor": {
            "type": "string",
            "enum": ["center", "bottom", "top", "min_x", "max_x", "min_y", "max_y", "min_z", "max_z"],
            "description": "Point of the part's world bounding box (default center). bottom/top = centre of the lower/upper face."
        },
        "at": vec3_schema("Explicit world-space pivot point, instead of an anchor."),
        "offset": vec3_schema("World-space offset added to the anchor or point.")
    })
}

fn clip_properties() -> Value {
    json!({
        "name": str_schema("Clip name, e.g. idle, walk, fire, turret_spin. An existing clip with this name is replaced."),
        "loop": { "type": "boolean", "default": false },
        "duration": { "type": "number", "description": "Clip length in seconds (default: last key time)." },
        "tracks": { "type": "array", "minItems": 1, "items": track_schema() }
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "anim_open",
            "description": "Open a .glb file to animate (replaces the file currently open). Returns its parts and clips.",
            "inputSchema": { "type": "object", "required": ["path"], "properties": { "path": str_schema("Path to a .glb file.") } }
        },
        {
            "name": "anim_inspect",
            "description": "List the parts (name, parent, children, world pivot, world bounds, triangles, local transform) and clips of the open model.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "anim_set_pivot",
            "description": "Move a part's pivot (origin) without moving its geometry. Do this before animating the part.",
            "inputSchema": { "type": "object", "required": ["part"], "additionalProperties": false, "properties": pivot_properties() }
        },
        {
            "name": "anim_parent",
            "description": "Attach a part to a parent part (or to the scene root when parent is omitted) without moving it, so it follows the parent's motion.",
            "inputSchema": {
                "type": "object",
                "required": ["part"],
                "additionalProperties": false,
                "properties": { "part": str_schema("Part to attach."), "parent": str_schema("New parent part; omit for the scene root.") }
            }
        },
        {
            "name": "anim_clip",
            "description": "Create or replace an animation clip made of keyframed tracks (one per part and channel).",
            "inputSchema": { "type": "object", "required": ["name", "tracks"], "additionalProperties": false, "properties": clip_properties() }
        },
        {
            "name": "anim_remove_clip",
            "description": "Delete a clip.",
            "inputSchema": { "type": "object", "required": ["name"], "properties": { "name": str_schema("Clip name.") } }
        },
        {
            "name": "anim_apply",
            "description": "Apply several operations at once, all or nothing. Each op is an object with \"op\": set_pivot | parent | clip | remove_clip and the same fields as the matching tool.",
            "inputSchema": {
                "type": "object",
                "required": ["ops"],
                "properties": { "ops": { "type": "array", "items": { "type": "object", "required": ["op"] } } }
            }
        },
        {
            "name": "anim_export",
            "description": "Write the animated model to a .glb file (default: <name>_animated.glb next to the opened file). Missing directories are created; the result gives the absolute path written.",
            "inputSchema": { "type": "object", "properties": { "path": str_schema("Output .glb path (a relative path is resolved against the server's working directory).") } }
        },
        {
            "name": "anim_preview",
            "description": "Render the model as a PNG contact sheet: several frames sampled across a clip (or the rest pose when clip is omitted), same camera for every frame, each labelled with its time. Use it to check that the motion looks right.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "clip": str_schema("Clip to sample; omit for the rest pose."),
                    "frames": { "type": "integer", "minimum": 1, "maximum": 24, "description": "Number of frames spread over the clip (default 6)." },
                    "times": { "type": "array", "items": { "type": "number", "minimum": 0 }, "maxItems": 24, "description": "Explicit times in seconds, instead of frames." },
                    "azimuth": { "type": "number", "description": "Horizontal camera angle in degrees around +Y; the camera looks from direction (cos a, 0, -sin a). For a model facing +Z (Forma characters): -90 = front, 90 = back, 0 = from +X (the character's left side), 180 = from -X (its right side). Default -60: three-quarter front view from the +X side." },
                    "elevation": { "type": "number", "description": "Camera height angle in degrees: 0 = level, 90 = top view, negative = from below (default 25)." },
                    "zoom": { "type": "number", "description": "Zoom factor (default 1)." }
                }
            }
        },
        {
            "name": "anim_check",
            "description": "Sample a clip and report pairs of parts that interpenetrate more than at rest, and parts that go below the ground (the lowest point of the rest pose). The overlap test compares oriented bounding boxes, not exact shapes: confirm each reported pair with anim_preview at its time.",
            "inputSchema": {
                "type": "object",
                "required": ["clip"],
                "additionalProperties": false,
                "properties": {
                    "clip": str_schema("Clip name."),
                    "samples": { "type": "integer", "minimum": 2, "maximum": 240, "description": "Number of sampled times (default 48)." }
                }
            }
        },
        {
            "name": "anim_script",
            "description": "Return the replayable list of operations applied to this model (also embedded in exported files).",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

struct Session {
    doc: Option<Document>,
    source: Option<PathBuf>,
}

fn text(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn default_output(source: &Path) -> PathBuf {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    source.with_file_name(format!("{stem}_animated.glb"))
}

impl Session {
    fn doc(&mut self) -> Result<&mut Document, String> {
        self.doc
            .as_mut()
            .ok_or_else(|| "no model is open: call anim_open with a .glb path first".to_string())
    }

    fn part_summary(&mut self, names: &[&str]) -> Result<Value, String> {
        let report = self.doc()?.inspect();
        let parts: Vec<_> = report
            .parts
            .into_iter()
            .filter(|p| names.contains(&p.name.as_str()))
            .collect();
        Ok(json!(parts))
    }

    fn apply(&mut self, op: Op) -> Result<Vec<String>, String> {
        self.doc()?.apply(op).map_err(|e| e.to_string())
    }

    fn call(&mut self, name: &str, args: Value) -> Result<(String, Option<Vec<u8>>), String> {
        match name {
            "anim_preview" => {
                let doc = self.doc()?;
                let clip = args.get("clip").and_then(Value::as_str);
                let times: Vec<f64> = match args.get("times").and_then(Value::as_array) {
                    Some(list) if !list.is_empty() => {
                        list.iter().filter_map(Value::as_f64).take(24).collect()
                    }
                    _ => {
                        let frames =
                            args.get("frames").and_then(Value::as_u64).unwrap_or(6) as usize;
                        doc.sample_times(clip, frames).map_err(|e| e.to_string())?
                    }
                };
                let defaults = RenderOptions::default();
                let opts = RenderOptions {
                    azimuth: args
                        .get("azimuth")
                        .and_then(Value::as_f64)
                        .unwrap_or(defaults.azimuth),
                    elevation: args
                        .get("elevation")
                        .and_then(Value::as_f64)
                        .unwrap_or(defaults.elevation),
                    zoom: args
                        .get("zoom")
                        .and_then(Value::as_f64)
                        .unwrap_or(defaults.zoom),
                    ..defaults
                };
                let image = doc.render(clip, &times, &opts).map_err(|e| e.to_string())?;
                let summary = json!({
                    "clip": clip,
                    "times": times,
                    "width": image.width,
                    "height": image.height,
                    "camera": { "azimuth": opts.azimuth, "elevation": opts.elevation, "zoom": opts.zoom },
                });
                Ok((text(&summary), Some(image.to_png())))
            }
            "anim_check" => {
                let clip = args
                    .get("clip")
                    .and_then(Value::as_str)
                    .ok_or("`clip` is required")?;
                let samples = args.get("samples").and_then(Value::as_u64).unwrap_or(48) as usize;
                let report = self
                    .doc()?
                    .check_clip(clip, samples)
                    .map_err(|e| e.to_string())?;
                Ok((text(&json!(report)), None))
            }
            _ => self.call_text(name, args).map(|t| (t, None)),
        }
    }

    fn call_text(&mut self, name: &str, args: Value) -> Result<String, String> {
        let args = if args.is_object() { args } else { json!({}) };
        let as_op = |kind: &str, args: &Value| -> Result<Op, String> {
            let mut obj = args.clone();
            obj["op"] = json!(kind);
            serde_json::from_value(obj).map_err(|e| format!("invalid arguments: {e}"))
        };
        match name {
            "anim_open" => {
                let path = PathBuf::from(
                    args.get("path")
                        .and_then(Value::as_str)
                        .ok_or("`path` is required")?,
                );
                let bytes = std::fs::read(&path)
                    .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                let doc = Document::from_glb(&bytes).map_err(|e| e.to_string())?;
                let report = doc.inspect();
                self.doc = Some(doc);
                self.source = Some(path);
                Ok(text(&json!(report)))
            }
            "anim_inspect" => Ok(text(&json!(self.doc()?.inspect()))),
            "anim_set_pivot" => {
                let op = as_op("set_pivot", &args)?;
                let warnings = self.apply(op)?;
                let part = args
                    .get("part")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let mut names = vec![part.clone()];
                if let Some(p) = self
                    .doc()?
                    .inspect()
                    .parts
                    .into_iter()
                    .find(|p| p.name == part)
                {
                    names.extend(p.children);
                }
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                Ok(text(
                    &json!({ "ok": true, "warnings": warnings, "parts": self.part_summary(&refs)? }),
                ))
            }
            "anim_parent" => {
                let op = as_op("parent", &args)?;
                let warnings = self.apply(op)?;
                let part = args.get("part").and_then(Value::as_str).unwrap_or_default();
                let parent = args.get("parent").and_then(Value::as_str);
                let names: Vec<&str> = [Some(part), parent].into_iter().flatten().collect();
                Ok(text(
                    &json!({ "ok": true, "warnings": warnings, "parts": self.part_summary(&names)? }),
                ))
            }
            "anim_clip" => {
                let op = as_op("clip", &args)?;
                let warnings = self.apply(op)?;
                let clip_name = args.get("name").and_then(Value::as_str).unwrap_or_default();
                let clip = self
                    .doc()?
                    .inspect()
                    .clips
                    .into_iter()
                    .find(|c| c.name == clip_name);
                Ok(text(
                    &json!({ "ok": true, "warnings": warnings, "clip": clip }),
                ))
            }
            "anim_remove_clip" => {
                let op = as_op("remove_clip", &args)?;
                let warnings = self.apply(op)?;
                Ok(text(&json!({ "ok": true, "warnings": warnings })))
            }
            "anim_apply" => {
                let ops: Vec<Op> =
                    serde_json::from_value(args.get("ops").cloned().unwrap_or(Value::Null))
                        .map_err(|e| format!("invalid ops: {e}"))?;
                let count = ops.len();
                let warnings = self.doc()?.apply_all(ops).map_err(|e| e.to_string())?;
                let report = self.doc()?.inspect();
                Ok(text(
                    &json!({ "ok": true, "applied": count, "warnings": warnings, "clips": report.clips }),
                ))
            }
            "anim_export" => {
                let path = match args.get("path").and_then(Value::as_str) {
                    Some(p) => PathBuf::from(p),
                    None => default_output(self.source.as_deref().ok_or("no model is open")?),
                };
                let bytes = self.doc()?.to_glb();
                let path = crate::write_output(&path, &bytes)?;
                let clips: Vec<String> = self
                    .doc()?
                    .inspect()
                    .clips
                    .into_iter()
                    .map(|c| c.name)
                    .collect();
                Ok(text(
                    &json!({ "ok": true, "path": path, "bytes": bytes.len(), "clips": clips }),
                ))
            }
            "anim_script" => {
                let doc = self.doc()?;
                let mut body = json!({ "ops": doc.ops() });
                if !doc.load_warnings().is_empty() {
                    body["warnings"] = json!(doc.load_warnings());
                }
                Ok(text(&body))
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }
}

/// Tools that change the open model: on a panic their partial changes are rolled back.
const MUTATING_TOOLS: &[&str] = &[
    "anim_set_pivot",
    "anim_parent",
    "anim_clip",
    "anim_remove_clip",
    "anim_apply",
];

/// Runs one tool call so that a panic (a bug, or a file the loader did not foresee) becomes a
/// tool error instead of killing the server and losing the session.
fn guarded<T>(
    session: &mut Session,
    name: &str,
    call: impl FnOnce(&mut Session) -> Result<T, String>,
) -> Result<T, String> {
    let snapshot = MUTATING_TOOLS.contains(&name).then(|| session.doc.clone());
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(session))) {
        Ok(result) => result,
        Err(payload) => {
            if let Some(doc) = snapshot {
                session.doc = doc;
            }
            let reason = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            Err(format!(
                "internal error in {name}: {reason}. The open model is unchanged by this call; please report the bug"
            ))
        }
    }
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        for k in 0..4 {
            if k <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * k)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn handle(session: &mut Session, message: Value) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let version = negotiate_protocol(params.get("protocolVersion").and_then(Value::as_str));
            response(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "tritou-anim", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => response(id, json!({})),
        "tools/list" => response(id, json!({ "tools": tools() })),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            let (content, is_error) = match guarded(session, name, |s| s.call(name, args)) {
                Ok((body, image)) => {
                    let mut content = vec![json!({ "type": "text", "text": body })];
                    if let Some(png) = image {
                        content.push(json!({ "type": "image", "mimeType": "image/png", "data": base64(&png) }));
                    }
                    (content, false)
                }
                Err(e) => (
                    vec![json!({ "type": "text", "text": format!("error: {e}") })],
                    true,
                ),
            };
            response(id, json!({ "content": content, "isError": is_error }))
        }
        _ => error(id, -32601, &format!("method not found: {method}")),
    })
}

pub fn serve() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut session = Session {
        doc: None,
        source: None,
    };
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&mut session, message),
            Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(reply) = reply {
            writeln!(
                stdout,
                "{}",
                serde_json::to_string(&reply).unwrap_or_default()
            )?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session {
            doc: None,
            source: None,
        }
    }

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(format!(
            "{}/../../tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
    }

    fn call(session: &mut Session, id: u64, tool: &str, args: Value) -> Value {
        handle(
            session,
            json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": tool, "arguments": args } }),
        )
        .expect("a reply")
    }

    fn initialize(version: Value) -> Value {
        let reply = handle(
            &mut session(),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": version } }),
        )
        .unwrap();
        reply["result"]["protocolVersion"].clone()
    }

    #[test]
    fn initialize_negotiates_a_supported_protocol_version() {
        assert_eq!(initialize(json!("2025-06-18")), json!("2025-06-18"));
        assert_eq!(initialize(json!("2024-11-05")), json!("2024-11-05"));
        let newest = json!(SUPPORTED_PROTOCOLS[0]);
        assert_eq!(initialize(json!("1999-01-01")), newest);
        assert_eq!(initialize(json!("2099-12-31")), newest);
        assert_eq!(initialize(Value::Null), newest);
    }

    #[test]
    fn a_panic_becomes_a_tool_error_and_rolls_back_the_model() {
        let mut s = session();
        let r = call(
            &mut s,
            1,
            "anim_open",
            json!({ "path": fixture("walker.glb") }),
        );
        assert_eq!(r["result"]["isError"], json!(false), "{r}");
        let before = s.doc.as_ref().unwrap().inspect().parts.len();
        let result: Result<(), String> = guarded(&mut s, "anim_apply", |s| {
            s.doc.as_mut().unwrap().apply_all(vec![]).unwrap();
            s.doc = None;
            panic!("boom");
        });
        let err = result.unwrap_err();
        assert!(
            err.contains("internal error") && err.contains("boom"),
            "{err}"
        );
        assert_eq!(s.doc.as_ref().unwrap().inspect().parts.len(), before);
    }

    #[test]
    fn a_malformed_file_is_an_error_and_the_server_keeps_its_session() {
        let dir = std::env::temp_dir().join(format!("tritou-anim-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bytes = std::fs::read(fixture("walker.glb")).unwrap();
        let json_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let mut root: Value = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
        root["nodes"][0]["children"] = json!([999]);
        let mut text = serde_json::to_vec(&root).unwrap();
        while !text.len().is_multiple_of(4) {
            text.push(b' ');
        }
        let bin = &bytes[20 + json_len..];
        let mut out = Vec::new();
        out.extend_from_slice(&bytes[0..8]);
        out.extend_from_slice(&((12 + 8 + text.len() + bin.len()) as u32).to_le_bytes());
        out.extend_from_slice(&(text.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&text);
        out.extend_from_slice(bin);
        let bad = dir.join("bad.glb");
        std::fs::write(&bad, out).unwrap();

        let mut s = session();
        call(
            &mut s,
            1,
            "anim_open",
            json!({ "path": fixture("walker.glb") }),
        );
        let r = call(&mut s, 2, "anim_open", json!({ "path": bad }));
        assert_eq!(r["result"]["isError"], json!(true), "{r}");
        assert!(r.to_string().contains("node 999"), "{r}");
        let r = call(&mut s, 3, "anim_inspect", json!({}));
        assert_eq!(r["result"]["isError"], json!(false), "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_creates_missing_directories_and_returns_the_absolute_path() {
        let dir = std::env::temp_dir().join(format!("tritou-anim-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("not/yet/there/walker.glb");
        let mut s = session();
        call(
            &mut s,
            1,
            "anim_open",
            json!({ "path": fixture("walker.glb") }),
        );
        let r = call(&mut s, 2, "anim_export", json!({ "path": target }));
        assert_eq!(r["result"]["isError"], json!(false), "{r}");
        let body: Value =
            serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let written = PathBuf::from(body["path"].as_str().unwrap());
        assert!(written.is_absolute(), "{written:?}");
        assert!(written.is_file(), "{written:?}");
        assert_eq!(written, std::fs::canonicalize(&target).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
