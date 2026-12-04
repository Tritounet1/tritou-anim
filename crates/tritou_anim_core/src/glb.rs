use serde_json::Value;

use crate::error::{AnimError, Result};

const MAGIC: u32 = 0x4654_6C67;
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

pub struct Glb {
    pub json: Value,
    pub bin: Vec<u8>,
}

fn read_u32(bytes: &[u8], at: usize) -> Result<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| AnimError::InvalidGlb("truncated file".into()))
}

pub fn parse(bytes: &[u8]) -> Result<Glb> {
    if read_u32(bytes, 0)? != MAGIC {
        return Err(AnimError::InvalidGlb(
            "missing glTF magic (only binary .glb is supported)".into(),
        ));
    }
    if read_u32(bytes, 4)? != 2 {
        return Err(AnimError::InvalidGlb("only glTF 2.0 is supported".into()));
    }
    let total = (read_u32(bytes, 8)? as usize).min(bytes.len());
    let mut json: Option<Value> = None;
    let mut bin = Vec::new();
    let mut at = 12;
    while at + 8 <= total {
        let len = read_u32(bytes, at)? as usize;
        let kind = read_u32(bytes, at + 4)?;
        let data = bytes
            .get(at + 8..at + 8 + len)
            .ok_or_else(|| AnimError::InvalidGlb("chunk overruns the file".into()))?;
        match kind {
            CHUNK_JSON => {
                json = Some(
                    serde_json::from_slice(data)
                        .map_err(|e| AnimError::InvalidGlb(format!("JSON chunk: {e}")))?,
                )
            }
            CHUNK_BIN if bin.is_empty() => bin = data.to_vec(),
            _ => {}
        }
        at += 8 + len;
    }
    let json = json.ok_or_else(|| AnimError::InvalidGlb("no JSON chunk".into()))?;
    let buffers = json
        .get("buffers")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    if buffers > 1 {
        return Err(AnimError::Unsupported(
            "several buffers (only one embedded buffer is supported)".into(),
        ));
    }
    if json.pointer("/buffers/0/uri").is_some() {
        return Err(AnimError::Unsupported(
            "external buffer URI (only embedded GLB buffers are supported)".into(),
        ));
    }
    Ok(Glb { json, bin })
}

fn pad(bytes: &mut Vec<u8>, with: u8) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(with);
    }
}

pub fn write(glb: &Glb) -> Vec<u8> {
    let mut json = serde_json::to_vec(&glb.json).unwrap_or_default();
    pad(&mut json, b' ');
    let mut bin = glb.bin.clone();
    pad(&mut bin, 0);
    let has_bin = !bin.is_empty();
    let total = 12 + 8 + json.len() + if has_bin { 8 + bin.len() } else { 0 };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&json);
    if has_bin {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(&bin);
    }
    out
}
