//! Wallpaper Engine shaders: GLSL with its own macros, `#include`s, and
//! JSON annotations that declare variants (`// [COMBO] {...}`) and tie
//! uniforms to material settings (`uniform float g_X; // {"material": ...}`).
//!
//! [`ShaderSource::load`] reads a shader pair with its includes and
//! annotations; [`ShaderSource::glsl`] turns it into GLSL 3.30 core for a
//! given set of combos.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::assets::Assets;
use crate::error::{Result, format_error};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    Vertex,
    Fragment,
}

/// A variant switch, `#define`d for the compiler.
#[derive(Debug, Clone, PartialEq)]
pub struct Combo {
    pub name: String,
    pub default: i64,
}

/// A uniform with its annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct Uniform {
    pub name: String,
    /// GLSL type as written (`float`, `vec3`, `sampler2D`, ...).
    pub ty: String,
    /// The material setting that feeds it (`constantshadervalues` key).
    pub material: Option<String>,
    /// For values: a number or `"x y z"`; for samplers: a texture or render
    /// target name.
    pub default: Option<Value>,
    /// For samplers: a combo set to 1 when a texture is bound.
    pub combo: Option<String>,
    pub annotation: Value,
}

impl Uniform {
    pub fn is_sampler(&self) -> bool {
        self.ty.starts_with("sampler")
    }

    /// For `g_TextureN`, N.
    pub fn texture_slot(&self) -> Option<usize> {
        self.name.strip_prefix("g_Texture")?.parse().ok()
    }
}

#[derive(Debug, Clone)]
pub struct ShaderSource {
    pub name: String,
    /// With includes inlined, still in Wallpaper Engine's dialect.
    pub vertex: String,
    pub fragment: String,
    pub combos: Vec<Combo>,
    pub uniforms: Vec<Uniform>,
}

impl ShaderSource {
    /// `shaders/<name>.vert` and `.frag` from `assets`.
    pub fn load(assets: &Assets, name: &str) -> Result<ShaderSource> {
        let read = |path: &str| -> Result<Option<String>> {
            Ok(assets.read(path)?.map(|(bytes, _)| String::from_utf8_lossy(&bytes).into_owned()))
        };
        let stage = |ext: &str| -> Result<String> {
            let path = format!("shaders/{name}.{ext}");
            let Some(source) = read(&path)? else { return format_error(format!("{path} not found")) };
            let source = expand_requires(&hoist_uniforms(&source), ext == "frag");
            let mut seen = BTreeSet::new();
            inline_includes(&source, &read, &mut seen, 0)
        };
        let vertex = stage("vert")?;
        let fragment = stage("frag")?;
        let fragment = add_missing_varyings(&vertex, &fragment);
        Ok(ShaderSource::from_sources(name, vertex, fragment))
    }

    /// From sources whose includes are already inlined.
    pub fn from_sources(name: &str, vertex: String, fragment: String) -> ShaderSource {
        let fragment = separate_stage_uniforms(&vertex, fragment);
        let mut combos: Vec<Combo> = Vec::new();
        let mut uniforms: Vec<Uniform> = Vec::new();
        for line in vertex.lines().chain(fragment.lines()) {
            if let Some(c) = parse_combo(line)
                && !combos.iter().any(|x| x.name == c.name)
            {
                combos.push(c);
            }
            if let Some(u) = parse_uniform(line) {
                match uniforms.iter_mut().find(|x| x.name == u.name) {
                    // The fragment shader's annotation is usually the full one.
                    Some(existing) if existing.annotation.is_null() => *existing = u,
                    Some(_) => {}
                    None => uniforms.push(u),
                }
            }
        }
        ShaderSource { name: name.to_owned(), vertex, fragment, combos, uniforms }
    }

    pub fn uniform(&self, name: &str) -> Option<&Uniform> {
        self.uniforms.iter().find(|u| u.name == name)
    }

    /// The combos to compile with: each declared one at its default, then
    /// `set` (which may add undeclared ones, like `VERSION`).
    pub fn defines(&self, set: &BTreeMap<String, i64>) -> BTreeMap<String, i64> {
        let mut out: BTreeMap<String, i64> = self.combos.iter().map(|c| (c.name.clone(), c.default)).collect();
        // Materials may name combos in lower case (`"lightmap": 1`).
        out.extend(set.iter().map(|(k, v)| (k.to_ascii_uppercase(), *v)));
        out
    }

    /// GLSL 3.30 core for `stage`, with `defines` (see [`Self::defines`]).
    pub fn glsl(&self, stage: Stage, defines: &BTreeMap<String, i64>) -> String {
        let body = match stage {
            Stage::Vertex => &self.vertex,
            Stage::Fragment => &self.fragment,
        };
        translate(body, stage, defines)
    }
}

/// The lines of `source` that `defines` keep: a small preprocessor for
/// `#if`, `#ifdef`, `#ifndef`, `#elif`, `#else` and `#endif`, with the
/// conditions shaders use (`defined`, `!`, comparisons, `&&`, `||`,
/// parentheses). `#define NAME N` lines it keeps count too. A condition it
/// can't work out keeps every branch, so callers looking for something
/// should treat the answer as "maybe".
pub fn active_lines(source: &str, defines: &BTreeMap<String, i64>) -> String {
    let mut out = String::new();
    for (line, live) in source.lines().zip(live_lines(source, defines)) {
        if live {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// For each line of `source` (as `str::lines` splits it), whether
/// [`active_lines`] keeps it: false for the conditional directives
/// themselves and the lines of branches `defines` leave out.
pub fn live_lines(source: &str, defines: &BTreeMap<String, i64>) -> Vec<bool> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        /// This branch is in.
        Taking,
        /// An earlier branch was taken, or the whole block is out.
        Done,
        /// Not yet: a later `#elif`/`#else` may be.
        Waiting,
        /// Unknown condition: every branch is kept.
        Unknown,
    }
    let mut defines = defines.clone();
    let mut stack: Vec<State> = Vec::new();
    let mut out = Vec::new();
    let live = |stack: &[State]| stack.iter().all(|s| matches!(s, State::Taking | State::Unknown));
    for line in source.lines() {
        let t = line.trim_start();
        let directive = t.strip_prefix('#').map(str::trim_start);
        let (word, rest) = match directive {
            Some(d) => {
                let end = d.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(d.len());
                (&d[..end], d[end..].split("//").next().unwrap_or("").trim())
            }
            None => ("", ""),
        };
        let outer_live = live(&stack[..stack.len().saturating_sub(if matches!(word, "elif" | "else" | "endif") { 1 } else { 0 })]);
        let decide = |cond: Option<bool>| match cond {
            Some(true) => State::Taking,
            Some(false) => State::Waiting,
            None => State::Unknown,
        };
        match word {
            "if" | "ifdef" | "ifndef" => {
                let cond = match word {
                    "ifdef" => Some(defines.contains_key(rest)),
                    "ifndef" => Some(!defines.contains_key(rest)),
                    _ => condition(rest, &defines),
                };
                stack.push(if outer_live { decide(cond) } else { State::Done });
            }
            "elif" => {
                if let Some(top) = stack.last_mut() {
                    *top = match *top {
                        State::Waiting if outer_live => decide(condition(rest, &defines)),
                        State::Unknown => State::Unknown,
                        _ => State::Done,
                    };
                }
            }
            "else" => {
                if let Some(top) = stack.last_mut() {
                    *top = match *top {
                        State::Waiting if outer_live => State::Taking,
                        State::Unknown => State::Unknown,
                        _ => State::Done,
                    };
                }
            }
            "endif" => {
                stack.pop();
            }
            _ if live(&stack) => {
                if word == "define" {
                    let mut parts = rest.split_whitespace();
                    if let Some(name) = parts.next().filter(|n| !n.contains('(')) {
                        let value = parts.next().and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
                        defines.insert(name.to_owned(), value);
                    }
                } else if word == "undef" {
                    defines.remove(rest);
                }
                out.push(true);
                continue;
            }
            _ => {}
        }
        out.push(false);
    }
    out
}

/// A preprocessor condition's value, if it's one this understands.
fn condition(expr: &str, defines: &BTreeMap<String, i64>) -> Option<bool> {
    let tokens = tokens(expr)?;
    let mut p = Parser { tokens: &tokens, at: 0, defines };
    let v = p.or()?;
    (p.at == tokens.len()).then_some(v != 0)
}

fn tokens(expr: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_alphanumeric() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(chars[start..i].iter().collect());
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            if matches!(two.as_str(), "==" | "!=" | "<=" | ">=" | "&&" | "||") {
                out.push(two);
                i += 2;
            } else if "()!<>".contains(c) {
                out.push(c.to_string());
                i += 1;
            } else {
                return None;
            }
        }
    }
    Some(out)
}

struct Parser<'a> {
    tokens: &'a [String],
    at: usize,
    defines: &'a BTreeMap<String, i64>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.at).map(String::as_str)
    }
    fn next(&mut self) -> Option<&str> {
        self.at += 1;
        self.tokens.get(self.at - 1).map(String::as_str)
    }
    fn or(&mut self) -> Option<i64> {
        let mut v = self.and()?;
        while self.peek() == Some("||") {
            self.next();
            let r = self.and()?;
            v = (v != 0 || r != 0) as i64;
        }
        Some(v)
    }
    fn and(&mut self) -> Option<i64> {
        let mut v = self.compare()?;
        while self.peek() == Some("&&") {
            self.next();
            let r = self.compare()?;
            v = (v != 0 && r != 0) as i64;
        }
        Some(v)
    }
    fn compare(&mut self) -> Option<i64> {
        let v = self.unary()?;
        let op = match self.peek() {
            Some(op @ ("==" | "!=" | "<" | ">" | "<=" | ">=")) => op.to_owned(),
            _ => return Some(v),
        };
        self.next();
        let r = self.unary()?;
        Some(match op.as_str() {
            "==" => v == r,
            "!=" => v != r,
            "<" => v < r,
            ">" => v > r,
            "<=" => v <= r,
            _ => v >= r,
        } as i64)
    }
    fn unary(&mut self) -> Option<i64> {
        let token = self.next()?.to_owned();
        match token.as_str() {
            "!" => Some((self.unary()? == 0) as i64),
            "(" => {
                let v = self.or()?;
                (self.next()? == ")").then_some(v)
            }
            "defined" => {
                let paren = self.peek() == Some("(");
                if paren {
                    self.next();
                }
                let name = self.next()?.to_owned();
                if paren && self.next()? != ")" {
                    return None;
                }
                Some(self.defines.contains_key(&name) as i64)
            }
            t if t.chars().all(|c| c.is_ascii_digit()) => t.parse().ok(),
            t if t.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') => Some(self.defines.get(t).copied().unwrap_or(0)),
            _ => None,
        }
    }
}

/// Suffix for a fragment shader's own copy of a uniform; see
/// [`separate_stage_uniforms`].
pub const FRAGMENT_COPY: &str = "_frag";

/// Wallpaper Engine runs on Direct3D, where each stage has its own
/// constants, so a vertex and a fragment shader may declare the same
/// uniform for different settings: `foliagesway` has `g_Strength` for
/// `strength` (default 100) in one and `strengthuv` (0.3) in the other. In
/// one GL program they'd be one uniform, so where the two declarations name
/// different settings the fragment shader's is renamed (`g_Strength_frag`)
/// and gets its own value. Uniforms without settings, which the renderer
/// sets itself (`g_Time`), stay shared.
fn separate_stage_uniforms(vertex: &str, fragment: String) -> String {
    let vertex_uniforms: Vec<Uniform> = vertex.lines().filter_map(parse_uniform).collect();
    let mut out = fragment;
    let fragment_uniforms: Vec<Uniform> = out.lines().filter_map(parse_uniform).collect();
    for f in &fragment_uniforms {
        if f.is_sampler() || f.ty.starts_with("mat") || f.annotation.is_null() {
            continue;
        }
        let Some(v) = vertex_uniforms.iter().find(|v| v.name == f.name) else { continue };
        if v.annotation.is_null() || (v.material == f.material && v.default == f.default) {
            continue;
        }
        out = rename_identifier(&out, &f.name, &format!("{}{FRAGMENT_COPY}", f.name));
    }
    out
}

/// `source` with every whole identifier `from` replaced by `to`.
fn rename_identifier(source: &str, from: &str, to: &str) -> String {
    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(i) = rest.find(from) {
        let before = rest[..i].chars().next_back();
        let after = rest[i + from.len()..].chars().next();
        out.push_str(&rest[..i]);
        if before.is_some_and(is_ident) || after.is_some_and(is_ident) {
            out.push_str(from);
        } else {
            out.push_str(to);
        }
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

const MAX_INCLUDE_DEPTH: usize = 16;

/// Inlines `#include "x"` (from `shaders/x`), each file once.
fn inline_includes(
    source: &str,
    read: &dyn Fn(&str) -> Result<Option<String>>,
    seen: &mut BTreeSet<String>,
    depth: usize,
) -> Result<String> {
    if depth > MAX_INCLUDE_DEPTH {
        return format_error("includes nested too deeply");
    }
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("#include") {
            let name = rest.trim().trim_matches(['"', '<', '>']).trim();
            let path = format!("shaders/{name}");
            if seen.insert(path.to_ascii_lowercase()) {
                let Some(included) = read(&path)? else { return format_error(format!("{path} not found")) };
                out.push_str(&inline_includes(&included, read, seen, depth + 1)?);
                out.push('\n');
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// Moves the shader's own top-level `uniform` declarations above its first
/// `#include`: shared headers use uniforms the including shader declares
/// (`common_blur.h` samples `g_Texture0`), which Wallpaper Engine allows.
/// Only declarations outside `#if` blocks move, and only names declared once.
fn hoist_uniforms(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let Some(first_include) = lines.iter().position(|l| l.trim_start().starts_with("#include")) else {
        return source.to_owned();
    };
    let mut counts = BTreeMap::<String, usize>::new();
    for l in &lines {
        if let Some(u) = parse_uniform(l) {
            *counts.entry(u.name).or_default() += 1;
        }
    }
    let (mut depth, mut braces) = (0i32, 0i32);
    let mut hoisted = Vec::new();
    let mut keep = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if t.starts_with("#if") {
            depth += 1;
        } else if t.starts_with("#endif") {
            depth -= 1;
        }
        let movable = i > first_include
            && depth == 0
            && braces == 0
            && parse_uniform(line).is_some_and(|u| counts.get(&u.name) == Some(&1));
        if movable {
            hoisted.push(*line);
        } else {
            keep.push(*line);
        }
        braces += line.matches('{').count() as i32 - line.matches('}').count() as i32;
    }
    if hoisted.is_empty() {
        return source.to_owned();
    }
    let mut out = Vec::with_capacity(lines.len());
    out.extend_from_slice(&keep[..first_include]);
    out.extend(hoisted);
    out.extend_from_slice(&keep[first_include..]);
    out.join("\n") + "\n"
}

/// `#require LightingV1` pulls in the shared lighting code.
fn expand_requires(source: &str, fragment: bool) -> String {
    source
        .lines()
        .map(|line| match line.trim().strip_prefix("#require") {
            Some(what) if what.trim() == "LightingV1" => {
                format!("#include \"base/model_{}_v1.h\"", if fragment { "fragment" } else { "vertex" })
            }
            Some(_) => String::new(),
            None => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// The varyings `source` declares: name → the declaration line.
fn varyings(source: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or_default().trim();
        let Some(rest) = code.strip_prefix("varying ") else { continue };
        let words: Vec<&str> = rest.trim_end_matches(';').split_whitespace().filter(|w| !matches!(*w, "lowp" | "mediump" | "highp")).collect();
        if let [_, name, ..] = words[..] {
            out.entry(name.split('[').next().unwrap_or(name).to_owned()).or_insert_with(|| code.to_owned());
        }
    }
    out
}

/// Wallpaper Engine shares the vertex shader's varyings with the fragment
/// shader; some fragment shaders use one without declaring it. Those get
/// the vertex shader's declaration. (Ones declared with another size are
/// matched once the combos are known: `werender`'s `match_varyings`.)
fn add_missing_varyings(vertex: &str, fragment: &str) -> String {
    let declared = varyings(fragment);
    let used: BTreeSet<&str> = fragment.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).collect();
    let missing: Vec<String> = varyings(vertex)
        .into_iter()
        .filter(|(name, _)| !declared.contains_key(name) && used.contains(name.as_str()))
        .map(|(_, line)| line)
        .collect();
    if missing.is_empty() {
        return fragment.to_owned();
    }
    missing.join("\n") + "\n" + fragment
}

fn annotation(line: &str) -> Option<(&str, Value)> {
    let (code, comment) = line.split_once("//")?;
    let json = comment.trim();
    if !json.starts_with('{') {
        return Some((code, Value::Null));
    }
    Some((code, crate::json::parse(json.as_bytes()).unwrap_or(Value::Null)))
}

fn parse_combo(line: &str) -> Option<Combo> {
    let rest = line.trim_start().strip_prefix("//")?.trim_start().strip_prefix("[COMBO]")?;
    let json = crate::json::parse(rest.trim().as_bytes()).ok()?;
    Some(Combo {
        name: json["combo"].as_str()?.to_ascii_uppercase(),
        default: json["default"].as_i64().unwrap_or(0),
    })
}

fn parse_uniform(line: &str) -> Option<Uniform> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with("uniform ") {
        return None;
    }
    let (code, annotation) = annotation(trimmed).unwrap_or((trimmed, Value::Null));
    let decl = code.trim().trim_end_matches(';').trim();
    let mut words: Vec<&str> = decl.split_whitespace().skip(1).collect();
    // Precision qualifiers.
    words.retain(|w| !matches!(*w, "lowp" | "mediump" | "highp"));
    let [ty, name, ..] = words[..] else { return None };
    let name = name.split('[').next()?.to_owned();
    let text = |k: &str| annotation[k].as_str().map(str::to_owned);
    Some(Uniform {
        name,
        ty: ty.to_owned(),
        material: text("material"),
        default: annotation.get("default").cloned(),
        combo: text("combo").map(|c| c.to_ascii_uppercase()),
        annotation,
    })
}

/// Definitions for Wallpaper Engine's dialect, after `#version` and the combos.
const PRELUDE: &str = r#"
#define GLSL 1
#define mul(x, y) ((y) * (x))
#define frac fract
#define lerp mix
#define saturate(x) clamp(x, 0.0, 1.0)
#define CAST2(x) (vec2(x))
#define CAST3(x) (vec3(x))
#define CAST4(x) (vec4(x))
#define CAST3X3(x) (mat3(x))
#define CASTF(x) (float(x))
#define CASTI(x) (int(x))
#define CASTU(x) (uint(x))
#define float2 vec2
#define float3 vec3
#define float4 vec4
#define atan2 atan
#define ddx dFdx
#define ddy dFdy
#define fmod(x, y) ((x) - (y) * trunc((x) / (y)))
#define log10(x) (log2(x) * 0.301029995663981)
#define texSample2D texture
#define texSample2DLod textureLod
#define texSample2DCompare(s, uv, ref) texture(s, vec3(uv, ref))
#define DECLARE_SAMPLER2D_PARAMETER(name) sampler2D name
#define MAKE_SAMPLER2D_ARGUMENT(name) name
"#;

/// Builtins whose calls go through `wef_` wrappers (see [`wrappers`]).
const WRAPPED: &[&str] = &["max", "min", "pow", "step", "smoothstep", "mix", "dot"];

/// HLSL, which Wallpaper Engine compiles to on Windows, turns a scalar
/// into a vector where needed and drops extra components; GLSL doesn't, so
/// `max(0, v.rgb)` or `pow(v, 2.2)` don't compile. GLSL can't overload a
/// builtin either (declaring one hides the rest), so calls to these are
/// renamed to wrappers that have every GLSL overload plus the HLSL ones.
fn wrappers() -> String {
    let mut out = String::new();
    let mut f = |line: String| {
        out.push_str(&line);
        out.push('\n');
    };
    let floats = ["float", "vec2", "vec3", "vec4"];
    for t in floats {
        for name in ["max", "min"] {
            f(format!("{t} wef_{name}({t} a, {t} b) {{ return {name}(a, b); }}"));
        }
        f(format!("{t} wef_pow({t} a, {t} b) {{ return pow(a, b); }}"));
        f(format!("{t} wef_step({t} e, {t} x) {{ return step(e, x); }}"));
        f(format!("{t} wef_smoothstep({t} a, {t} b, {t} x) {{ return smoothstep(a, b, x); }}"));
        f(format!("{t} wef_mix({t} a, {t} b, {t} x) {{ return mix(a, b, x); }}"));
        f(format!("float wef_dot({t} a, {t} b) {{ return dot(a, b); }}"));
        if t == "float" {
            continue;
        }
        for name in ["max", "min"] {
            f(format!("{t} wef_{name}({t} a, float b) {{ return {name}(a, {t}(b)); }}"));
            f(format!("{t} wef_{name}(float a, {t} b) {{ return {name}({t}(a), b); }}"));
        }
        f(format!("{t} wef_pow({t} a, float b) {{ return pow(a, {t}(b)); }}"));
        f(format!("{t} wef_step(float e, {t} x) {{ return step({t}(e), x); }}"));
        f(format!("{t} wef_step({t} e, float x) {{ return step(e, {t}(x)); }}"));
        f(format!("{t} wef_smoothstep(float a, float b, {t} x) {{ return smoothstep({t}(a), {t}(b), x); }}"));
        f(format!("{t} wef_smoothstep({t} a, {t} b, float x) {{ return smoothstep(a, b, {t}(x)); }}"));
        f(format!("{t} wef_mix({t} a, {t} b, float x) {{ return mix(a, b, {t}(x)); }}"));
        f(format!("{t} wef_mix(float a, {t} b, float x) {{ return mix({t}(a), b, {t}(x)); }}"));
        f(format!("{t} wef_mix({t} a, float b, float x) {{ return mix(a, {t}(b), {t}(x)); }}"));
    }
    for t in ["int", "ivec2", "ivec3", "ivec4", "uint"] {
        for name in ["max", "min"] {
            f(format!("{t} wef_{name}({t} a, {t} b) {{ return {name}(a, b); }}"));
        }
    }
    // Wider and narrower vectors: HLSL drops the extra components.
    for (wide, narrow, swizzle) in [("vec4", "vec3", "xyz"), ("vec4", "vec2", "xy"), ("vec3", "vec2", "xy")] {
        f(format!("{narrow} wef_mix({wide} a, {narrow} b, float t) {{ return mix(a.{swizzle}, b, {narrow}(t)); }}"));
        f(format!("{narrow} wef_mix({narrow} a, {wide} b, float t) {{ return mix(a, b.{swizzle}, {narrow}(t)); }}"));
        f(format!("float wef_dot({wide} a, {narrow} b) {{ return dot(a.{swizzle}, b); }}"));
        f(format!("float wef_dot({narrow} a, {wide} b) {{ return dot(a, b.{swizzle}); }}"));
    }
    out
}

/// Most lights a shader sees ([`LIGHTING_V1`]).
pub const MAX_LIGHTS: usize = 8;

/// Declared before the shader: Wallpaper Engine generates
/// `PerformLighting_V1` for the scene's lights, so this one reads them from
/// uniforms the renderer fills: `g_WefLightOrigin[i]` (xyz, radius) and
/// `g_WefLightColor[i]` (colour times intensity, falloff exponent).
const LIGHTING_V1_DECLARATION: &str = "uniform int g_WefLightCount;
uniform vec4 g_WefLightOrigin[8];
uniform vec4 g_WefLightColor[8];
vec3 PerformLighting_V1(vec3 worldPos, vec3 color, vec3 normal, vec3 viewVector, vec3 specularTint, vec3 f0, float roughness, float metallic);
";

/// Defined after it: point lights with `common_pbr_2.h`'s
/// `ComputePBRLightShadow` maths (GGX, Smith, Schlick; falloff to the
/// radius raised to the exponent), without shadows. Its own copy, since
/// not every shader that lights includes that header.
const LIGHTING_V1: &str = "
vec3 PerformLighting_V1(vec3 worldPos, vec3 color, vec3 normal, vec3 viewVector, vec3 specularTint, vec3 f0, float roughness, float metallic) {
    const float wef_pi = 3.141592653589793;
    vec3 total = vec3(0.0);
    vec3 N = normalize(normal);
    vec3 V = normalize(viewVector);
    float r2 = roughness * roughness;
    float r4 = r2 * r2;
    float k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    for (int i = 0; i < 8; ++i) {
        if (i >= g_WefLightCount) break;
        vec3 L = g_WefLightOrigin[i].xyz - worldPos;
        float distance = max(length(L), 0.0001);
        L /= distance;
        vec3 H = normalize(V + L);
        float falloff = clamp(1.0 - distance / max(g_WefLightOrigin[i].w, 0.0001), 0.0, 1.0);
        vec3 radiance = g_WefLightColor[i].rgb * (falloff > 0.0 ? pow(falloff, g_WefLightColor[i].w) : 0.0);
        float NH = max(dot(N, H), 0.0);
        float d = NH * NH * (r4 - 1.0) + 1.0;
        float NDF = r4 / (wef_pi * d * d);
        float NVg = max(dot(N, V), 0.001);
        float NLg = max(dot(N, L), 0.001);
        float G = NVg / (NVg * (1.0 - k) + k) * (NLg / (NLg * (1.0 - k) + k));
        vec3 F = f0 + (1.0 - f0) * pow(max(1.0 - max(dot(H, V), 0.0), 0.001), 5.0);
        float NL = max(dot(N, L), 0.0);
        vec3 specular = NDF * G * F / max(4.0 * max(dot(N, V), 0.0) * NL, 0.001);
        vec3 diffuse = (1.0 - metallic) * (vec3(1.0) - F);
        total += (diffuse * color / wef_pi + specular * specularTint) * radiance * NL;
    }
    return total;
}
";

/// The name `gl_FragColor` becomes.
pub const FRAG_OUTPUT: &str = "wef_FragColor";

fn translate(body: &str, stage: Stage, defines: &BTreeMap<String, i64>) -> String {
    let mut out = String::with_capacity(body.len() + 2048);
    out.push_str("#version 330 core\n");
    for (name, value) in defines {
        out.push_str(&format!("#define {name} {value}\n"));
    }
    out.push_str(PRELUDE);
    out.push_str(&wrappers());
    let lighting = body.contains("PerformLighting_V1(") && !body.contains("vec3 PerformLighting_V1(");
    if lighting {
        out.push_str(LIGHTING_V1_DECLARATION);
    }
    if stage == Stage::Fragment {
        out.push_str(&format!("out vec4 {FRAG_OUTPUT};\n"));
    }
    out.push_str("#line 1\n");
    let wrapped: Vec<(String, String)> = WRAPPED.iter().map(|f| (f.to_string(), format!("wef_{f}"))).collect();
    let mut replace: Vec<(&str, &str)> = match stage {
        Stage::Vertex => vec![("attribute", "in"), ("varying", "out")],
        Stage::Fragment => vec![("varying", "in"), ("gl_FragColor", FRAG_OUTPUT)],
    };
    replace.push(("sampler2DComparison", "sampler2DShadow"));
    replace.extend(wrapped.iter().map(|(a, b)| (a.as_str(), b.as_str())));
    out.push_str(&guard_uniforms(&replace_words(body, &replace)));
    if lighting {
        out.push_str(LIGHTING_V1);
    }
    out
}

/// HLSL merges repeated uniform declarations (a shader and the lighting
/// header both declare `g_ViewProjectionMatrix`); GLSL refuses them. Each
/// declaration is wrapped so only the first one the preprocessor sees
/// counts, then `#line` puts the numbering back so errors point at the
/// right source line.
fn guard_uniforms(body: &str) -> String {
    let mut out = String::with_capacity(body.len() + 1024);
    for (i, line) in body.lines().enumerate() {
        match parse_uniform(line) {
            Some(u) => out.push_str(&format!(
                "#ifndef WEF_U_{0}\n#define WEF_U_{0}\n{line}\n#endif\n#line {1}\n",
                u.name,
                i + 2
            )),
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

/// Replaces whole identifiers.
fn replace_words(text: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            out.push_str(pairs.iter().find(|(from, _)| *from == word.as_str()).map_or(word.as_str(), |(_, to)| to));
            word.clear();
        }
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations() {
        let s = ShaderSource::from_sources(
            "test",
            "// [COMBO] {\"material\":\"x\",\"combo\":\"LIGHTING\",\"default\":0}\nuniform mat4 g_ModelViewProjectionMatrix;\nattribute vec3 a_Position;\nvarying vec2 v_TexCoord;\n".into(),
            concat!(
                "// [COMBO] {\"combo\":\"lighting\",\"default\":1}\n",
                "uniform sampler2D g_Texture0; // {\"label\":\"albedo\",\"nonremovable\":true}\n",
                "uniform sampler2D g_Texture1; // {\"combo\":\"MASK\",\"default\":\"util/white\"}\n",
                "uniform mediump float g_Speed; // {\"material\":\"speed\",\"default\":2.5}\n",
                "uniform vec3 g_Colors[4];\n",
                "varying vec2 v_TexCoord;\n",
                "void main() { gl_FragColor = texSample2D(g_Texture0, v_TexCoord); }\n"
            )
            .into(),
        );
        assert_eq!(s.combos, vec![Combo { name: "LIGHTING".into(), default: 0 }], "first one wins");
        let speed = s.uniform("g_Speed").unwrap();
        assert_eq!((speed.ty.as_str(), speed.material.as_deref()), ("float", Some("speed")));
        assert_eq!(speed.default, Some(serde_json::json!(2.5)));
        let mask = s.uniform("g_Texture1").unwrap();
        assert!(mask.is_sampler());
        assert_eq!((mask.texture_slot(), mask.combo.as_deref()), (Some(1), Some("MASK")));
        assert_eq!(s.uniform("g_Colors").unwrap().ty, "vec3");

        let defines = s.defines(&[("VERSION".to_owned(), 1)].into());
        assert_eq!(defines, [("LIGHTING".to_owned(), 0), ("VERSION".to_owned(), 1)].into());
        let frag = s.glsl(Stage::Fragment, &defines);
        assert!(frag.starts_with("#version 330 core\n#define LIGHTING 0\n#define VERSION 1\n"));
        assert!(frag.contains("in vec2 v_TexCoord;"));
        assert!(frag.contains("wef_FragColor = texSample2D("));
        assert!(!frag.contains("wef_wef_"));
        let vert = s.glsl(Stage::Vertex, &defines);
        assert!(vert.contains("in vec3 a_Position;") && vert.contains("out vec2 v_TexCoord;"));
    }

    #[test]
    fn includes_once_each() {
        let read = |path: &str| -> Result<Option<String>> {
            Ok(match path {
                "shaders/a.h" => Some("#include \"common.h\"\nfloat a;".into()),
                "shaders/common.h" => Some("float common;".into()),
                _ => None,
            })
        };
        let src = "#include \"common.h\"\n#include \"a.h\"\nvoid main() {}";
        let out = inline_includes(src, &read, &mut BTreeSet::new(), 0).unwrap();
        assert_eq!(out.matches("float common;").count(), 1);
        assert!(out.contains("float a;"));
        assert!(inline_includes("#include \"missing.h\"", &read, &mut BTreeSet::new(), 0).is_err());
    }

    #[test]
    fn hoists_uniforms_used_by_includes() {
        let src = "#include \"common_blur.h\"\nvarying vec2 v;\nuniform sampler2D g_Texture0; // {}\n#if MASK\nuniform sampler2D g_Texture1;\n#endif\nvoid main() {}\n";
        let out = hoist_uniforms(src);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "uniform sampler2D g_Texture0; // {}");
        assert_eq!(lines[1], "#include \"common_blur.h\"");
        assert!(out.contains("#if MASK\nuniform sampler2D g_Texture1;\n#endif"), "inside #if stays");
        assert_eq!(hoist_uniforms("uniform float a;\nvoid main() {}\n"), "uniform float a;\nvoid main() {}\n");
    }

    #[test]
    fn shares_vertex_varyings_and_expands_requires() {
        let vert = "varying vec4 v_TexCoord;\nvarying vec2 v_Bounds; // packed\nvarying float v_Unused;\n";
        let frag = "varying vec4 v_TexCoord;\nvoid main() { float x = v_Bounds.x; }\n";
        let out = add_missing_varyings(vert, frag);
        assert!(out.starts_with("varying vec2 v_Bounds;\n"));
        assert_eq!(out.matches("v_TexCoord;").count(), 1);
        assert!(!out.contains("v_Unused"));
        assert!(expand_requires("#require LightingV1\nx", true).starts_with("#include \"base/model_fragment_v1.h\""));
    }

    #[test]
    fn repeated_uniforms_count_once_and_lines_keep_numbers() {
        let body = "uniform mat4 g_M;\nfloat a;\nuniform mat4 g_M; // again\nfloat b;\n";
        let out = guard_uniforms(body);
        assert_eq!(out.matches("#ifndef WEF_U_g_M").count(), 2);
        // `float b;` is line 4 of the original: the last #line before it says so.
        let before_b = &out[..out.find("float b;").unwrap()];
        assert!(before_b.trim_end().ends_with("#line 4"), "{out}");
    }

    #[test]
    fn replaces_whole_words_only() {
        assert_eq!(
            replace_words("varying vec2 my_varying; varyings", &[("varying", "in")]),
            "in vec2 my_varying; varyings"
        );
    }

    #[test]
    fn stages_keep_their_own_settings() {
        let s = ShaderSource::from_sources(
            "x",
            "uniform float g_Strength; // {\"material\":\"strength\",\"default\":100}\nuniform float g_Time;\nvoid main() { gl_Position = vec4(g_Strength * g_Time); }\n".into(),
            "uniform float g_Strength; // {\"material\":\"strengthuv\",\"default\":0.3}\nuniform float g_Time;\nuniform float g_StrengthX; // {\"material\":\"y\"}\nvoid main() { gl_FragColor = vec4(g_Strength + g_StrengthX, g_Time, 0, 1); }\n".into(),
        );
        assert!(s.fragment.contains("gl_FragColor = vec4(g_Strength_frag + g_StrengthX, g_Time"), "{}", s.fragment);
        assert!(s.vertex.contains("vec4(g_Strength * g_Time)"));
        let frag = s.uniform("g_Strength_frag").unwrap();
        assert_eq!(frag.material.as_deref(), Some("strengthuv"));
        assert_eq!(s.uniform("g_Strength").unwrap().material.as_deref(), Some("strength"));
        // Same setting in both: still one uniform.
        let t = ShaderSource::from_sources(
            "y",
            "uniform float g_A; // {\"material\":\"a\",\"default\":1}\n".into(),
            "uniform float g_A; // {\"material\":\"a\",\"default\":1}\n".into(),
        );
        assert!(t.uniform("g_A_frag").is_none());
    }

    #[test]
    fn keeps_the_active_branches() {
        let src = "a\n#if VERTICAL\nv\n#else\nh\n#endif\n#if MASK || BLURALPHA == 0\nm\n#elif defined(X) && !(K > 1)\nx\n#else\ne\n#endif\n#if f(1)\nu\n#else\nw\n#endif\n#ifdef GLSL\n#define Q 2\n#endif\n#if Q == 2\nq\n#endif\nz\n";
        let d = |pairs: &[(&str, i64)]| pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect::<BTreeMap<_, _>>();
        assert_eq!(active_lines(src, &d(&[("BLURALPHA", 1)])), "a\nh\ne\nu\nw\nz\n");
        assert_eq!(active_lines(src, &d(&[("VERTICAL", 1), ("BLURALPHA", 0)])), "a\nv\nm\nu\nw\nz\n");
        assert_eq!(active_lines(src, &d(&[("BLURALPHA", 1), ("X", 0), ("GLSL", 1)])), "a\nh\nx\nu\nw\n#define Q 2\nq\nz\n");
    }
}
