//! 3D models (`.mdl`), as Wallpaper Engine compiles them from FBX or OBJ.
//!
//! Undocumented; worked out from the installed scenes (see
//! `docs/SCENE_RENDERER_LOG.md`). All little-endian:
//!
//! ```text
//! "MDLVnnnn\0"   version, four digits
//! u32 flags      what each vertex holds (below)
//! u32 names      material paths a mesh has: almost always 1
//! u32 meshes
//! per mesh:
//!   material paths, NUL-terminated
//!   u32          0
//!   (version 17 and later: f32 × 6 bounding box, u32 flags again)
//!   u32 bytes, then the vertices
//!   u32 bytes, then u16 indices, three per triangle
//!   (version 26: a few zero bytes before the next mesh)
//! (then skeleton and animation data, which models without bones leave
//! empty)
//! ```
//!
//! Puppets (skinned models) follow with a skeleton and their animations:
//!
//! ```text
//! "MDLSnnnn\0"   u32 end offset, u32 bones
//! per bone:      name (C string), u32 type, i32 parent (-1: none), u32 64,
//!                f32 × 16 local matrix (column-major), C string of JSON
//! version 2:     u16, u8 1 if bind matrices follow, then f32 × 16 per bone;
//!                8 bytes, u8, then per bone f32 × 3 and f32 × 16 (colliders?
//!                not used), then a little more up to the end offset
//! "MDLAnnnn\0"   u32 end, u32 animations
//! per animation: u32 id, u32, name, mode ("loop", "single", "mirror"),
//!                f32 fps, u32 frames, u32, u32 tracks (one per bone);
//!                per track u32, u32 bytes, (frames + 1) × f32 × 9: position,
//!                rotation (radians), scale, local to the parent;
//!                then (version 3) u32, u8 1 if per-bone curves follow, each
//!                u32, u32 bytes, (frames + 1) × f32 (an opacity, it seems)
//! ```
//!
//! The skin's bind pose is the bind matrices where there are any, else the
//! bones' own: with them, the pose an author calls "Reference" is the
//! picture as drawn. What follows an animation's tracks varies by version,
//! so the next animation is found by its header.
//!
//! Seen: versions 4, 14, 17, 23 and 26. Only the first material path of a
//! mesh is used; one model (audiophile's grid) has two.
//!
//! Vertex flags: 1 position (3 floats), 2 normal (3), 4 tangent (4, the
//! fourth the bitangent's sign), 8 texture coordinates (2), 32 two sets of
//! texture coordinates (4). In that order; texture coordinates have v = 0
//! at the top of the image.

use crate::error::{Result, format_error};

pub const POSITION: u32 = 1;
pub const NORMAL: u32 = 2;
pub const TANGENT: u32 = 4;
pub const TEXCOORD: u32 = 8;
pub const TEXCOORD2: u32 = 32;
/// Skinned (puppet) vertices: four bone indices, stored as u32 and read
/// into floats here.
pub const BLEND_INDICES: u32 = 0x80_0000;
/// And their four weights.
pub const BLEND_WEIGHTS: u32 = 0x100_0000;

#[derive(Debug, Clone, PartialEq)]
pub struct Mdl {
    pub version: u32,
    pub meshes: Vec<Mesh>,
    /// A puppet's bones; none for plain models, or when they can't be read.
    pub bones: Vec<Bone>,
    pub animations: Vec<Animation>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bone {
    pub parent: Option<usize>,
    /// Relative to the parent, column-major.
    pub local: [f32; 16],
    /// The pose the mesh was bound in, relative to the parent.
    pub bind: [f32; 16],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    /// What a layer's `animationlayers[].animation` names.
    pub id: u32,
    pub name: String,
    pub mode: Mode,
    pub fps: f32,
    pub frames: u32,
    /// Per bone, `frames + 1` keys: position, rotation (radians), scale.
    pub tracks: Vec<Vec<[f32; 9]>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Loop,
    /// Once, then holds the last frame.
    Single,
    /// Forwards, then backwards.
    Mirror,
}

impl Animation {
    pub fn duration(&self) -> f32 {
        if self.fps > 0.0 { self.frames as f32 / self.fps } else { 0.0 }
    }

    /// Each bone's key at `time` seconds in, between frames linearly.
    pub fn sample(&self, time: f32) -> Vec<[f32; 9]> {
        let frames = self.frames.max(1) as f32;
        let mut f = (time * self.fps).max(0.0);
        f = match self.mode {
            Mode::Loop => f % frames,
            Mode::Single => f.min(frames),
            Mode::Mirror => {
                let t = f % (2.0 * frames);
                if t > frames { 2.0 * frames - t } else { t }
            }
        };
        self.tracks
            .iter()
            .map(|keys| {
                let Some(last) = keys.len().checked_sub(1) else { return IDENTITY_KEY };
                let i = (f.floor() as usize).min(last);
                let (a, b) = (keys[i], keys[(i + 1).min(last)]);
                let t = f - i as f32;
                std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
            })
            .collect()
    }
}

/// Each bone's skinning matrix for a pose (one key per bone, local to the
/// parent): where the pose takes the bone, after undoing where the mesh was
/// bound to it. Column-major.
pub fn skin(bones: &[Bone], pose: &[[f32; 9]]) -> Vec<[f32; 16]> {
    let mut posed: Vec<[f32; 16]> = Vec::with_capacity(bones.len());
    let mut bound: Vec<[f32; 16]> = Vec::with_capacity(bones.len());
    for (i, bone) in bones.iter().enumerate() {
        let local = pose.get(i).map(key_matrix).unwrap_or(bone.bind);
        let (p, b) = match bone.parent {
            Some(parent) => (mul(&posed[parent], &local), mul(&bound[parent], &bone.bind)),
            None => (local, bone.bind),
        };
        posed.push(p);
        bound.push(b);
    }
    posed.iter().zip(&bound).map(|(p, b)| mul(p, &affine_inverse(b))).collect()
}

/// Position, then rotation (z, y, x), then scale, as a matrix.
pub fn key_matrix(k: &[f32; 9]) -> [f32; 16] {
    let [tx, ty, tz, rx, ry, rz, sx, sy, sz] = *k;
    let (cx, sxr) = (rx.cos(), rx.sin());
    let (cy, syr) = (ry.cos(), ry.sin());
    let (cz, szr) = (rz.cos(), rz.sin());
    // R = Rz · Ry · Rx, by columns.
    let r = [
        [cz * cy, szr * cy, -syr],
        [cz * syr * sxr - szr * cx, szr * syr * sxr + cz * cx, cy * sxr],
        [cz * syr * cx + szr * sxr, szr * syr * cx - cz * sxr, cy * cx],
    ];
    let s = [sx, sy, sz];
    let mut m = [0.0; 16];
    for c in 0..3 {
        for row in 0..3 {
            m[c * 4 + row] = r[c][row] * s[c];
        }
    }
    m[12] = tx;
    m[13] = ty;
    m[14] = tz;
    m[15] = 1.0;
    m
}

fn mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    std::array::from_fn(|i| {
        let (c, r) = (i / 4, i % 4);
        (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum()
    })
}

/// The inverse of a matrix with an affine last row.
fn affine_inverse(m: &[f32; 16]) -> [f32; 16] {
    let a = |r: usize, c: usize| m[c * 4 + r];
    let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(2, 1) * a(1, 2)) - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
        + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
    if det.abs() < 1e-12 {
        return IDENTITY;
    }
    let inv = |r: usize, c: usize| -> f32 {
        // Cofactor of (c, r), over the determinant.
        let rows: Vec<usize> = (0..3).filter(|&x| x != c).collect();
        let cols: Vec<usize> = (0..3).filter(|&x| x != r).collect();
        let minor = a(rows[0], cols[0]) * a(rows[1], cols[1]) - a(rows[0], cols[1]) * a(rows[1], cols[0]);
        let sign = if (r + c).is_multiple_of(2) { 1.0 } else { -1.0 };
        sign * minor / det
    };
    let mut out = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            out[c * 4 + r] = inv(r, c);
        }
    }
    for r in 0..3 {
        out[12 + r] = -(0..3).map(|c| out[c * 4 + r] * m[12 + c]).sum::<f32>();
    }
    out[15] = 1.0;
    out
}

pub const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

impl Mesh {
    /// Vertex positions moved by `skins` (from [`skin`]), by each vertex's
    /// bones and weights. Unskinned meshes come back as they are.
    pub fn skinned_positions(&self, skins: &[[f32; 16]]) -> Vec<[f32; 3]> {
        let stride = self.stride();
        let bones = self.offset(BLEND_INDICES);
        let weights = self.offset(BLEND_WEIGHTS);
        self.vertices
            .chunks_exact(stride)
            .map(|v| {
                let p = [v[0], v[1], v[2]];
                let (Some(bi), Some(wi)) = (bones, weights) else { return p };
                let mut out = [0.0f32; 3];
                let mut total = 0.0;
                for k in 0..4 {
                    let w = v[wi + k];
                    let Some(m) = skins.get(v[bi + k] as usize).filter(|_| w > 0.0) else { continue };
                    for (r, o) in out.iter_mut().enumerate() {
                        *o += w * (m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r]);
                    }
                    total += w;
                }
                if total > 0.0 { out.map(|x| x / total) } else { p }
            })
            .collect()
    }
}

/// A matrix as a key: position, rotation (z, y, x order, as
/// [`key_matrix`] builds), scale.
pub fn matrix_key(m: &[f32; 16]) -> [f32; 9] {
    let len = |c: usize| (m[c * 4] * m[c * 4] + m[c * 4 + 1] * m[c * 4 + 1] + m[c * 4 + 2] * m[c * 4 + 2]).sqrt();
    let s = [len(0), len(1), len(2)];
    let r = |row: usize, c: usize| if s[c] > 0.0 { m[c * 4 + row] / s[c] } else { 0.0 };
    let ry = (-r(2, 0)).clamp(-1.0, 1.0).asin();
    let rx = r(2, 1).atan2(r(2, 2));
    let rz = r(1, 0).atan2(r(0, 0));
    [m[12], m[13], m[14], rx, ry, rz, s[0], s[1], s[2]]
}

/// One animation layer's part in a pose: its keys, how much it counts, and
/// whether it adds to the layers before it (else it blends towards itself).
pub struct Blend<'a> {
    pub keys: &'a [[f32; 9]],
    pub weight: f32,
    pub additive: bool,
}

/// The pose that animation layers make together, in order, starting from
/// the bind pose.
pub fn blend(bones: &[Bone], layers: &[Blend]) -> Vec<[f32; 9]> {
    let bind: Vec<[f32; 9]> = bones.iter().map(|b| matrix_key(&b.bind)).collect();
    let mut pose = bind.clone();
    for layer in layers {
        let w = layer.weight.clamp(0.0, 1.0);
        for (i, p) in pose.iter_mut().enumerate() {
            let Some(k) = layer.keys.get(i) else { continue };
            for c in 0..9 {
                p[c] = if layer.additive { p[c] + (k[c] - bind[i][c]) * w } else { p[c] + (k[c] - p[c]) * w };
            }
        }
    }
    pose
}

/// A key that moves nothing.
pub const IDENTITY_KEY: [f32; 9] = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    pub material: String,
    pub flags: u32,
    /// Interleaved, [`Mesh::stride`] floats a vertex.
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
}

impl Mesh {
    /// Floats a vertex.
    pub fn stride(&self) -> usize {
        stride(self.flags)
    }

    /// Where an attribute starts within a vertex, in floats, if it's there.
    pub fn offset(&self, attribute: u32) -> Option<usize> {
        let mut at = 0;
        for (flag, size) in LAYOUT {
            let present = self.flags & flag != 0 || (flag == TEXCOORD && self.flags & TEXCOORD2 != 0);
            if flag == attribute {
                return present.then_some(at);
            }
            if present {
                at += size;
            }
        }
        None
    }
}

/// Attributes in order, and their floats. Two sets of texture coordinates
/// sit where one would, as four floats.
const LAYOUT: [(u32, usize); 6] = [(POSITION, 3), (NORMAL, 3), (TANGENT, 4), (BLEND_INDICES, 4), (BLEND_WEIGHTS, 4), (TEXCOORD, 2)];

fn stride(flags: u32) -> usize {
    let mut n = 0;
    for (flag, size) in LAYOUT {
        if flags & flag != 0 {
            n += size;
        }
    }
    if flags & TEXCOORD2 != 0 {
        n += if flags & TEXCOORD != 0 { 2 } else { 4 };
    }
    n
}

/// Flags this parser knows; others change the vertex layout in ways it
/// can't follow (bones, colours).
const KNOWN: u32 = POSITION | NORMAL | TANGENT | TEXCOORD | TEXCOORD2 | BLEND_INDICES | BLEND_WEIGHTS;

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.bytes.len());
        let Some(end) = end else { return format_error(format!("model ends early (at byte {})", self.at)) };
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn text(&mut self) -> Result<String> {
        let rest = &self.bytes[self.at.min(self.bytes.len())..];
        let Some(end) = rest.iter().position(|&b| b == 0) else { return format_error("model: unterminated name") };
        let text = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.at += end + 1;
        Ok(text)
    }
}

pub fn parse(bytes: &[u8]) -> Result<Mdl> {
    let magic = bytes.get(..9).unwrap_or_default();
    if !magic.starts_with(b"MDLV") || magic.get(8) != Some(&0) {
        return format_error("not a model (no MDLV header)");
    }
    let version: u32 = std::str::from_utf8(&magic[4..8]).ok().and_then(|v| v.parse().ok()).ok_or_else(|| crate::error::Error::Format("model: bad version".into()))?;
    let mut r = Reader { bytes, at: 9 };
    let flags = r.u32()?;
    let names = r.u32()?;
    let count = r.u32()?;
    if count > 4096 || !(1..=16).contains(&names) {
        return format_error(format!("model: {count} meshes"));
    }
    let mut meshes = Vec::new();
    for _ in 0..count {
        // Zero bytes between meshes (version 26); a path never starts with one.
        while r.bytes.get(r.at) == Some(&0) && !meshes.is_empty() {
            r.at += 1;
        }
        let material = r.text()?;
        for _ in 1..names {
            r.text()?;
        }
        let _ = r.u32()?;
        let mut mesh_flags = flags;
        if version >= 17 {
            r.take(24)?;
            mesh_flags = r.u32()?;
        } else if version >= 16 {
            // Puppets at version 16: the flags again, without a box.
            mesh_flags = r.u32()?;
        }
        if mesh_flags & !KNOWN != 0 || mesh_flags & POSITION == 0 {
            return format_error(format!("model version {version}: vertex flags {mesh_flags} aren't understood"));
        }
        let vertex_bytes = r.u32()? as usize;
        let stride = stride(mesh_flags) * 4;
        if !vertex_bytes.is_multiple_of(stride) {
            return format_error(format!("model version {version}: {vertex_bytes} vertex bytes don't fit {stride}-byte vertices"));
        }
        let mut vertices: Vec<f32> = r.take(vertex_bytes)?.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect();
        // Bone indices are integers.
        if let Some(at) = (Mesh { material: String::new(), flags: mesh_flags, vertices: Vec::new(), indices: Vec::new() }).offset(BLEND_INDICES) {
            for vertex in vertices.chunks_exact_mut(stride / 4) {
                for v in &mut vertex[at..at + 4] {
                    *v = v.to_bits() as f32;
                }
            }
        }
        let index_bytes = r.u32()? as usize;
        let indices: Vec<u16> = r.take(index_bytes)?.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let vertex_count = vertex_bytes / stride;
        if !indices.len().is_multiple_of(3) || indices.iter().any(|&i| i as usize >= vertex_count) {
            return format_error(format!("model version {version}: indices don't fit the {vertex_count} vertices"));
        }
        meshes.push(Mesh { material, flags: mesh_flags, vertices, indices });
    }
    // A skeleton that can't be read leaves the model as it is.
    let bones = skeleton(bytes, r.at).unwrap_or_default();
    let animations = if bones.is_empty() { Vec::new() } else { animations(bytes, r.at, bones.len()).unwrap_or_default() };
    Ok(Mdl { version, meshes, bones, animations })
}

/// Where `tag` ("MDLS") starts at or after `from`, with its version.
fn section(bytes: &[u8], from: usize, tag: &[u8; 4]) -> Option<(usize, u32)> {
    let at = from + bytes.get(from..)?.windows(4).position(|w| w == tag)?;
    let digits = std::str::from_utf8(bytes.get(at + 4..at + 8)?).ok()?;
    (bytes.get(at + 8) == Some(&0)).then_some(())?;
    Some((at + 9, digits.parse().ok()?))
}

fn matrix(r: &mut Reader) -> Result<[f32; 16]> {
    let b = r.take(64)?;
    Ok(std::array::from_fn(|i| f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())))
}

fn skeleton(bytes: &[u8], from: usize) -> Option<Vec<Bone>> {
    let (at, version) = section(bytes, from, b"MDLS")?;
    let mut r = Reader { bytes, at };
    let end = r.u32().ok()? as usize;
    let count = r.u32().ok()? as usize;
    if count == 0 || count > 1024 {
        return None;
    }
    let mut bones = Vec::with_capacity(count);
    for _ in 0..count {
        r.text().ok()?;
        let _kind = r.u32().ok()?;
        let parent = r.u32().ok()? as i32;
        if r.u32().ok()? != 64 {
            return None;
        }
        let local = matrix(&mut r).ok()?;
        r.text().ok()?;
        let parent = usize::try_from(parent).ok().filter(|&p| p < bones.len());
        bones.push(Bone { parent, local, bind: local });
    }
    // Version 2: bind matrices, if the flag says so and they fit.
    if version >= 2 && r.take(2).is_ok() && r.take(1).ok() == Some(&[1][..]) && r.at + 64 * count <= end.min(bytes.len()) {
        for bone in &mut bones {
            bone.bind = matrix(&mut r).ok()?;
        }
    }
    Some(bones)
}

fn animations(bytes: &[u8], from: usize, bones: usize) -> Option<Vec<Animation>> {
    let (at, _version) = section(bytes, from, b"MDLA")?;
    let mut r = Reader { bytes, at };
    let _end = r.u32().ok()?;
    let count = r.u32().ok()? as usize;
    let mut out = Vec::new();
    for _ in 0..count.min(1024) {
        // The header: the next place one reads, within a little.
        let start = r.at;
        let Some(found) = (start..(start + 4096).min(bytes.len())).find_map(|p| animation(bytes, p, bones)) else { break };
        let (animation, next) = found;
        out.push(animation);
        r.at = next;
    }
    Some(out)
}

/// An animation at `at`, if a well-formed one starts there, and where it
/// ends (after its tracks).
fn animation(bytes: &[u8], at: usize, bones: usize) -> Option<(Animation, usize)> {
    let mut r = Reader { bytes, at };
    let id = r.u32().ok()?;
    if r.u32().ok()? > 1 {
        return None;
    }
    let name = r.text().ok()?;
    if name.len() > 256 || name.chars().any(char::is_control) {
        return None;
    }
    let mode = match r.text().ok()?.as_str() {
        "loop" => Mode::Loop,
        "single" => Mode::Single,
        "mirror" => Mode::Mirror,
        _ => return None,
    };
    let fps = f32::from_le_bytes(r.take(4).ok()?.try_into().ok()?);
    let frames = r.u32().ok()?;
    let _ = r.u32().ok()?;
    let count = r.u32().ok()? as usize;
    if !(fps > 0.0 && fps <= 1000.0) || frames == 0 || frames > 1_000_000 || count != bones {
        return None;
    }
    let mut tracks = Vec::with_capacity(count);
    for _ in 0..count {
        let _ = r.u32().ok()?;
        let n = r.u32().ok()? as usize;
        if n != (frames as usize + 1) * 36 {
            return None;
        }
        let keys = r.take(n).ok()?.as_chunks::<36>().0.iter().map(|k| std::array::from_fn(|i| f32::from_le_bytes(k[i * 4..i * 4 + 4].try_into().unwrap()))).collect();
        tracks.push(keys);
    }
    Some((Animation { id, name, mode, fps, frames, tracks }, r.at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(version: &str, flags: u32, vertices: &[f32], indices: &[u16]) -> Vec<u8> {
        let mut b = format!("MDLV{version}\0").into_bytes();
        for v in [flags, 1, 1] {
            b.extend(v.to_le_bytes());
        }
        b.extend(b"materials/x.json\0");
        b.extend(0u32.to_le_bytes());
        if version.parse::<u32>().unwrap() >= 17 {
            for f in [-1.0f32, -1.0, -1.0, 1.0, 1.0, 1.0] {
                b.extend(f.to_le_bytes());
            }
            b.extend(flags.to_le_bytes());
        }
        b.extend(((vertices.len() * 4) as u32).to_le_bytes());
        for v in vertices {
            b.extend(v.to_le_bytes());
        }
        b.extend(((indices.len() * 2) as u32).to_le_bytes());
        for i in indices {
            b.extend(i.to_le_bytes());
        }
        b.push(0);
        b
    }

    #[test]
    fn reads_meshes_of_each_layout() {
        // Position, normal, texture coordinates: 8 floats.
        let tri: Vec<f32> = (0..24).map(|i| i as f32).collect();
        let m = parse(&build("0004", 11, &tri, &[0, 1, 2])).unwrap();
        assert_eq!(m.version, 4);
        let mesh = &m.meshes[0];
        assert_eq!((mesh.material.as_str(), mesh.stride(), mesh.indices.as_slice()), ("materials/x.json", 8, &[0u16, 1, 2][..]));
        assert_eq!((mesh.offset(NORMAL), mesh.offset(TANGENT), mesh.offset(TEXCOORD)), (Some(3), None, Some(6)));
        // With tangents and two sets of coordinates: 3 + 3 + 4 + 4.
        let wide = vec![0.0; 14 * 3];
        let m = parse(&build("0014", 39, &wide, &[0, 1, 2])).unwrap();
        assert_eq!((m.meshes[0].stride(), m.meshes[0].offset(TEXCOORD)), (14, Some(10)));
        // Puppets: bone indices (integers) and weights before the UVs.
        let one: Vec<f32> = [1.0, 2.0, 0.0, f32::from_bits(3), 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.5, 0.25].to_vec();
        let skinned: Vec<f32> = one.iter().chain(&one).chain(&one).copied().collect();
        let m = parse(&build("0013", 9 | BLEND_INDICES | BLEND_WEIGHTS, &skinned, &[0, 1, 2])).unwrap();
        let mesh = &m.meshes[0];
        assert_eq!((mesh.stride(), mesh.offset(BLEND_INDICES), mesh.offset(TEXCOORD)), (13, Some(3), Some(11)));
        assert_eq!(&mesh.vertices[3..7], &[3.0, 0.0, 0.0, 0.0]);
        // Version 17 and later: a bounding box first.
        let m = parse(&build("0026", 9, &[0.0; 15], &[0, 1, 2])).unwrap();
        assert_eq!(m.meshes[0].stride(), 5);
    }

    /// A one-mesh puppet: two bones (the second 10 to the right of the
    /// first), bound with the second at 20 instead; one animation turning
    /// the root a quarter and back.
    fn puppet() -> Vec<u8> {
        let flags = 9 | BLEND_INDICES | BLEND_WEIGHTS;
        let vertex = |x: f32, bone: u32| -> Vec<f32> {
            let mut v = vec![x, 0.0, 0.0, f32::from_bits(bone), 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
            v.truncate(13);
            v
        };
        let verts: Vec<f32> = [vertex(20.0, 1), vertex(0.0, 0), vertex(5.0, 0)].concat();
        let mut b = build("0019", flags, &verts, &[0, 1, 2]);
        let translate = |x: f32| -> Vec<u8> {
            let mut m = IDENTITY;
            m[12] = x;
            m.iter().flat_map(|f| f.to_le_bytes()).collect()
        };
        let mut s = Vec::new();
        s.extend(2u32.to_le_bytes());
        for (parent, x) in [(-1i32, 0.0f32), (0, 10.0)] {
            s.push(0);
            s.extend(1u32.to_le_bytes());
            s.extend(parent.to_le_bytes());
            s.extend(64u32.to_le_bytes());
            s.extend(translate(x));
            s.extend(b"{}\0");
        }
        s.extend([0, 0, 1]);
        s.extend(translate(0.0));
        s.extend(translate(20.0));
        s.extend([0; 9]);
        let end = (b.len() + 13 + s.len()) as u32;
        b.extend(b"MDLS0002\0");
        b.extend(end.to_le_bytes());
        b.extend(s);
        b.extend(b"MDLA0003\0");
        b.extend(0u32.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend(7u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend(b"Turn\0loop\0");
        b.extend(1.0f32.to_le_bytes());
        b.extend(2u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend(2u32.to_le_bytes());
        let quarter = std::f32::consts::FRAC_PI_2;
        for keys in [[0.0, quarter, 0.0], [20.0, 0.0, 0.0]] {
            let (x, turns) = if keys[0] == 0.0 { (0.0, keys) } else { (20.0, [0.0; 3]) };
            b.extend(0u32.to_le_bytes());
            b.extend((3u32 * 36).to_le_bytes());
            for rz in turns {
                for f in [x, 0.0, 0.0, 0.0, 0.0, rz, 1.0, 1.0, 1.0] {
                    b.extend(f32::to_le_bytes(f));
                }
            }
        }
        b.extend([0; 16]);
        b
    }

    #[test]
    fn reads_and_poses_puppets() {
        let m = parse(&puppet()).unwrap();
        assert_eq!(m.bones.len(), 2);
        assert_eq!((m.bones[1].parent, m.bones[1].local[12], m.bones[1].bind[12]), (Some(0), 10.0, 20.0));
        let a = &m.animations[0];
        assert_eq!((a.id, a.name.as_str(), a.mode, a.frames, a.tracks.len()), (7, "Turn", Mode::Loop, 2, 2));
        // At the first frame the pose is the bind pose: nothing moves.
        let mesh = &m.meshes[0];
        let p = mesh.skinned_positions(&skin(&m.bones, &a.sample(0.0)));
        for (got, want) in p.iter().zip([[20.0, 0.0, 0.0], [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]) {
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4), "{p:?}");
        }
        // A quarter turn of the root, one second in, takes both bones with it.
        let p = mesh.skinned_positions(&skin(&m.bones, &a.sample(1.0)));
        for (got, want) in p.iter().zip([[0.0, 20.0, 0.0], [0.0, 0.0, 0.0], [0.0, 5.0, 0.0]]) {
            assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-3), "{p:?}");
        }
        // Matrices and keys convert both ways.
        let k = [3.0, 4.0, 5.0, 0.1, -0.2, 0.3, 1.0, 2.0, 0.5];
        let back = matrix_key(&key_matrix(&k));
        assert!(k.iter().zip(back).all(|(a, b)| (a - b).abs() < 1e-5), "{back:?}");
        // Layers: half of the turn, from the bind pose.
        let full = a.sample(1.0);
        let half = blend(&m.bones, &[Blend { keys: &full, weight: 0.5, additive: false }]);
        assert!((half[0][5] - std::f32::consts::FRAC_PI_4).abs() < 1e-5 && (half[1][0] - 20.0).abs() < 1e-5);
        // Halfway there, and looping back.
        assert!((a.sample(0.5)[0][5] - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
        assert!((a.sample(2.5)[0][5] - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
    }

    #[test]
    fn refuses_what_it_cant_follow() {
        assert!(parse(b"MDLV0014").is_err());
        assert!(parse(&build("0014", 9 | 64, &[0.0; 15], &[0, 1, 2])).is_err());
        // An index past the vertices.
        assert!(parse(&build("0014", 9, &[0.0; 15], &[0, 1, 3])).is_err());
    }
}
