//! Compiled shader programs, cached by shader and combos.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use glow::HasContext;
use wescene::assets::Assets;
use wescene::shader::{ShaderSource, Stage};

/// Vertex attributes every program gets, by location.
pub const ATTRIBUTES: &[(&str, u32)] = &[
    ("a_Position", 0),
    ("a_TexCoord", 1),
    ("a_Color", 2),
    // Particles.
    ("a_TexCoordVec4", 3),
    ("a_TexCoordC2", 4),
    ("a_TexCoordVec4C1", 5),
    // Rope particles.
    ("a_PositionVec4", 6),
    ("a_TexCoordVec4C2", 7),
    ("a_TexCoordVec4C3", 8),
    ("a_TexCoordC4", 9),
    // Models.
    ("a_Normal", 10),
    ("a_Tangent4", 11),
];

/// An attribute's fixed location.
pub fn attribute(name: &str) -> Option<u32> {
    ATTRIBUTES.iter().find(|(n, _)| *n == name).map(|(_, l)| *l)
}

pub struct Program {
    pub program: glow::Program,
    pub source: Arc<ShaderSource>,
    pub defines: BTreeMap<String, i64>,
    /// It reads the audio spectrum (`g_AudioSpectrum...`) with these
    /// combos: the uniform survived the compiler, so it's really used.
    pub uses_audio: bool,
    locations: HashMap<String, Option<glow::UniformLocation>>,
}

impl Program {
    pub fn location(&mut self, gl: &glow::Context, name: &str) -> Option<glow::UniformLocation> {
        if let Some(l) = self.locations.get(name) {
            return *l;
        }
        let l = unsafe { gl.get_uniform_location(self.program, name) };
        self.locations.insert(name.to_owned(), l);
        l
    }
}

#[derive(Debug)]
pub struct CompileError {
    pub shader: String,
    pub stage: &'static str,
    pub log: String,
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}): {}", self.shader, self.stage, self.log.trim())
    }
}

const MAX_REPAIRS: usize = 16;

/// Bugs in stock shaders, fixed in the text.
fn fix_known_bugs(mut source: ShaderSource) -> ShaderSource {
    // genericropeparticle's path without geometry shaders offsets the rope
    // by -1 instead of centring it (its geometry shader centres it).
    source.vertex = source.vertex.replace("position += right * uvs.x * 2.0 - 1.0;", "position += right * (uvs.x * 2.0 - 1.0);");
    source
}

/// Fixes what HLSL would have accepted, from the compiler's first error: a
/// value of the wrong vector size or type in an initializer or assignment
/// (`vec3 c = v4;`, `int n = 2.0;`, `uv = v4;`) gets converted the way HLSL
/// converts implicitly.
pub fn repair(glsl: &str, log: &str) -> Option<String> {
    if let Some(fixed) = repair_call(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_arithmetic(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_float_modulo(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_mixed_scalars(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_compound_assignment(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_texture_coordinates(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_ternary_condition(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_preprocessor(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_const_initializer(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_bool_arithmetic(glsl, log) {
        return Some(fixed);
    }
    if let Some(fixed) = repair_written_input(glsl, log) {
        return Some(fixed);
    }
    for line in log.lines() {
        let Some((place, message)) = line.split_once(": error: ") else { continue };
        let rest = message
            .strip_prefix("initializer of type ")
            .or_else(|| message.strip_prefix("value of type "))?;
        let Some((from, to)) = rest.split_once(" cannot be assigned to variable of type ") else { continue };
        let (from, to) = (from.trim(), to.trim());
        let mut position = place.split(':').nth(1)?.split(['(', ')']);
        let logical: usize = position.next()?.parse().ok()?;
        let column: usize = position.next().and_then(|c| c.parse().ok()).unwrap_or(1);
        let start = line_offset(glsl, logical)?;
        // The `=` of this statement: from the column the compiler points at.
        let from_col = start + column.saturating_sub(1).min(glsl[start..].find('\n').unwrap_or(0));
        // The declarator: in `vec2 a = 0.0, b = 0.0;` the compiler points at
        // the statement, so the first initializer not yet converted.
        let mut eq = from_col + find_assign(&glsl[from_col..])?;
        let end = loop {
            // To the `;`, or the `,` before another declarator, outside
            // brackets.
            let mut depth = 0i32;
            let (end, c) = glsl[eq..].char_indices().find(|&(_, c)| {
                match c {
                    '(' | '[' => depth += 1,
                    ')' | ']' => depth -= 1,
                    _ => {}
                }
                c == ';' || (c == ',' && depth == 0)
            })?;
            let end = eq + end;
            if c == ',' && glsl[eq + 1..end].trim().starts_with(&format!("{to}(")) {
                eq = end + find_assign(&glsl[end..])?;
                continue;
            }
            break end;
        };
        let expr = glsl[eq + 1..end].trim();
        let mut fixed = String::with_capacity(glsl.len() + 32);
        fixed.push_str(&glsl[..=eq]);
        fixed.push(' ');
        fixed.push_str(&convert(expr, from, to));
        fixed.push_str(&glsl[end..]);
        return Some(fixed);
    }
    None
}

/// A call to a function with one overload, with arguments HLSL would have
/// converted (`rotateVec2(v4, a)` for `rotateVec2(vec2, float)`): the
/// arguments are converted explicitly.
fn repair_call(glsl: &str, log: &str) -> Option<String> {
    let mut lines = log.lines().skip_while(|l| !l.contains(": error: "));
    let first = lines.next()?;
    let (place, message) = first.split_once(": error: ")?;
    let call = message.strip_prefix("no matching function for call to `")?.split('\'').next()?;
    let (name, given) = call.split_once('(')?;
    let given: Vec<&str> = given.trim_end_matches(')').split(',').map(str::trim).collect();
    // The candidates follow, indented; only a single one is unambiguous.
    let candidates: Vec<&str> = lines
        .take_while(|l| l.split_once(": error: ").is_some_and(|(_, m)| m.starts_with("   ")))
        .map(|l| l.split_once(": error: ").unwrap().1.trim())
        .collect();
    let [candidate] = candidates[..] else { return None };
    let wanted: Vec<&str> = candidate.split_once('(')?.1.trim_end_matches(')').split(',').map(|a| a.split_whitespace().next().unwrap_or("")).collect();
    if wanted.len() != given.len() {
        return None;
    }
    let logical: usize = place.split(':').nth(1)?.split('(').next()?.parse().ok()?;
    let start = line_offset(glsl, logical)?;
    let end = start + glsl[start..].find('\n').unwrap_or(glsl.len() - start);
    // The call on that line, as a whole word.
    let text = &glsl[start..end];
    let at = text.match_indices(&format!("{name}(")).map(|(i, _)| i).find(|&i| {
        i == 0 || !text.as_bytes()[i - 1].is_ascii_alphanumeric() && text.as_bytes()[i - 1] != b'_'
    })?;
    let open = start + at + name.len();
    // Split the arguments at top-level commas.
    let mut depth = 0;
    let mut args = Vec::new();
    let mut arg_start = open + 1;
    let mut close = None;
    for (i, c) in glsl[open..end].char_indices() {
        let i = open + i;
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => {
                depth -= 1;
                if depth == 0 {
                    args.push((arg_start, i));
                    close = Some(i);
                    break;
                }
            }
            ',' if depth == 1 => {
                args.push((arg_start, i));
                arg_start = i + 1;
            }
            _ => {}
        }
    }
    close?;
    if args.len() != given.len() {
        return None;
    }
    let mut fixed = String::with_capacity(glsl.len() + 32);
    let mut last = 0;
    let mut changed = false;
    for ((a, b), (from, to)) in args.iter().zip(given.iter().zip(&wanted)) {
        if from != to {
            fixed.push_str(&glsl[last..*a]);
            fixed.push_str(&convert(glsl[*a..*b].trim(), from, to));
            last = *b;
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    fixed.push_str(&glsl[last..]);
    Some(fixed)
}

/// Arithmetic on vectors of different sizes (`v3 - vec2(x)`), which HLSL
/// allows by dropping the wider one's extra components. Mesa points at the
/// left operand; when both operands are simple enough to size (a declared
/// name, a swizzle, a constructor), the wider one is narrowed.
fn repair_arithmetic(glsl: &str, log: &str) -> Option<String> {
    let first = log.lines().find(|l| l.contains(": error: "))?;
    let (place, message) = first.split_once(": error: ")?;
    if !message.starts_with("vector size mismatch for arithmetic operator") {
        return None;
    }
    let mut position = place.split(':').nth(1)?.split(['(', ')']);
    let logical: usize = position.next()?.parse().ok()?;
    let column: usize = position.next()?.parse().ok()?;
    let start = line_offset(glsl, logical)? + column.checked_sub(1)?;
    let (a_end, a_size) = operand(glsl, start)?;
    let rest = &glsl[a_end..];
    let op_at = a_end + rest.len() - rest.trim_start().len();
    if !matches!(glsl.as_bytes().get(op_at)?, b'+' | b'-' | b'*' | b'/') {
        return None;
    }
    let after = &glsl[op_at + 1..];
    let b_start = op_at + 1 + after.len() - after.trim_start().len();
    let (b_end, b_size) = operand(glsl, b_start)?;
    let ((from, to), size) = match a_size.cmp(&b_size) {
        std::cmp::Ordering::Greater if b_size > 1 => ((start, a_end), b_size),
        std::cmp::Ordering::Less if a_size > 1 => ((b_start, b_end), a_size),
        _ => return None,
    };
    let ty = if size == 1 { "float".to_owned() } else { format!("vec{size}") };
    Some(format!("{}{ty}({}){}", &glsl[..from], &glsl[from..to], &glsl[to..]))
}

/// `%` on floats (`frequency % RESOLUTION`), which HLSL allows as `fmod`.
/// Mesa points at the left operand; `a % b` becomes `fmod(float(a),
/// float(b))`, with the prelude's `fmod`, which truncates as HLSL's does.
/// What the result is assigned to gets converted by a later repair.
fn repair_float_modulo(glsl: &str, log: &str) -> Option<String> {
    let first = log.lines().find(|l| l.contains(": error: "))?;
    let (place, message) = first.split_once(": error: ")?;
    if !message.starts_with("LHS of operator % must be an integer") && !message.starts_with("RHS of operator % must be an integer") {
        return None;
    }
    let mut position = place.split(':').nth(1)?.split(['(', ')']);
    let logical: usize = position.next()?.parse().ok()?;
    let column: usize = position.next()?.parse().ok()?;
    let start = line_offset(glsl, logical)? + column.checked_sub(1)?;
    let a_end = expression_end(glsl, start)?;
    let rest = &glsl[a_end..];
    let op_at = a_end + rest.len() - rest.trim_start().len();
    if glsl.as_bytes().get(op_at) != Some(&b'%') || glsl.as_bytes().get(op_at + 1) == Some(&b'=') {
        return None;
    }
    let after = &glsl[op_at + 1..];
    let b_start = op_at + 1 + after.len() - after.trim_start().len();
    let b_end = expression_end(glsl, b_start)?;
    Some(format!(
        "{}fmod(float({}), float({})){}",
        &glsl[..start],
        glsl[start..a_end].trim(),
        glsl[b_start..b_end].trim(),
        &glsl[b_end..]
    ))
}

/// Arithmetic on scalars of different kinds (`u + 1`, `u % RESOLUTION`
/// with `uint u`), which HLSL promotes (int to uint to float) and GLSL 3.30
/// refuses. Mesa points at the left operand. When both operands' kinds can
/// be told (a declaration, a literal, a `#define`d literal; a parenthesised
/// expression by its first operand), the lower one is converted.
fn repair_mixed_scalars(glsl: &str, log: &str) -> Option<String> {
    let first = log.lines().find(|l| l.contains(": error: "))?;
    let (place, message) = first.split_once(": error: ")?;
    if !message.starts_with("could not implicitly convert operands to arithmetic operator")
        && !message.starts_with("could not implicitly convert operands to modulus (%) operator")
    {
        return None;
    }
    let mut position = place.split(':').nth(1)?.split(['(', ')']);
    let logical: usize = position.next()?.parse().ok()?;
    let column: usize = position.next()?.parse().ok()?;
    let start = line_offset(glsl, logical)? + column.checked_sub(1)?;
    let a_end = expression_end(glsl, start)?;
    let rest = &glsl[a_end..];
    let op_at = a_end + rest.len() - rest.trim_start().len();
    if !matches!(glsl.as_bytes().get(op_at)?, b'+' | b'-' | b'*' | b'/' | b'%') {
        return None;
    }
    let after = &glsl[op_at + 1..];
    let b_start = op_at + 1 + after.len() - after.trim_start().len();
    let b_end = expression_end(glsl, b_start)?;
    let rank = |t: &str| match t {
        "int" => Some(0),
        "uint" => Some(1),
        "float" => Some(2),
        _ => None,
    };
    let a = scalar_kind(glsl, &glsl[start..a_end])?;
    let b = scalar_kind(glsl, &glsl[b_start..b_end])?;
    let ((from, to), ty) = match rank(a)?.cmp(&rank(b)?) {
        std::cmp::Ordering::Less => ((start, a_end), b),
        std::cmp::Ordering::Greater => ((b_start, b_end), a),
        std::cmp::Ordering::Equal => return None,
    };
    Some(format!("{}{ty}({}){}", &glsl[..from], &glsl[from..to], &glsl[to..]))
}

/// `n *= f;` with an integer `n` and a float `f`, which HLSL computes in
/// float and truncates back: `n = int(float(n) * (f));`.
fn repair_compound_assignment(glsl: &str, log: &str) -> Option<String> {
    let first = log.lines().find(|l| l.contains(": error: "))?;
    let (place, message) = first.split_once(": error: ")?;
    let ty = message.strip_prefix("could not implicitly convert float to ")?.trim();
    if !matches!(ty, "int" | "uint") {
        return None;
    }
    let mut position = place.split(':').nth(1)?.split(['(', ')']);
    let logical: usize = position.next()?.parse().ok()?;
    let column: usize = position.next()?.parse().ok()?;
    let start = line_offset(glsl, logical)? + column.checked_sub(1)?;
    let name_end = expression_end(glsl, start)?;
    let rest = &glsl[name_end..];
    let op_at = name_end + rest.len() - rest.trim_start().len();
    let op = *glsl.as_bytes().get(op_at)?;
    if !matches!(op, b'+' | b'-' | b'*' | b'/') || glsl.as_bytes().get(op_at + 1) != Some(&b'=') {
        return None;
    }
    let end = op_at + glsl[op_at..].find(';')?;
    let name = glsl[start..name_end].trim();
    let expr = glsl[op_at + 2..end].trim();
    Some(format!("{}{name} = {ty}(float({name}) {} ({expr})){}", &glsl[..start], op as char, &glsl[end..]))
}

/// `texture(sampler2D, vec4)`: HLSL's `tex2D` takes the first two
/// components of a wider coordinate; GLSL wants exactly a `vec2`. The
/// coordinate becomes `vec2(...)`, which drops the rest the same way.
fn repair_texture_coordinates(glsl: &str, log: &str) -> Option<String> {
    let first = log.lines().find(|l| l.contains(": error: "))?;
    let (place, message) = first.split_once(": error: ")?;
    let rest = message.strip_prefix("no matching function for call to `texture(")?;
    let (sampler, coordinate) = rest.split_once(')')?.0.split_once(", ")?;
    let size = match sampler {
        "sampler2D" => 2,
        "sampler3D" | "samplerCube" => 3,
        _ => return None,
    };
    if !matches!(coordinate, "vec3" | "vec4") || coordinate == format!("vec{size}") {
        return None;
    }
    let mut position = place.split(':').nth(1)?.split(['(', ')']);
    let logical: usize = position.next()?.parse().ok()?;
    let column: usize = position.next()?.parse().ok()?;
    let start = line_offset(glsl, logical)? + column.checked_sub(1)?;
    let open = start + glsl[start..].find('(')?;
    // The arguments: split at top-level commas.
    let b = glsl.as_bytes();
    let (mut depth, mut commas, mut close) = (0, Vec::new(), None);
    for (i, &c) in b.iter().enumerate().skip(open) {
        match c {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            b',' if depth == 1 => commas.push(i),
            b';' | b'\n' => return None,
            _ => {}
        }
    }
    let close = close?;
    let (from, to) = (*commas.first()? + 1, commas.get(1).copied().unwrap_or(close));
    let argument = glsl[from..to].trim();
    Some(format!("{} vec{size}({argument}){}", &glsl[..from], &glsl[to..]))
}

/// The first error's message and the span (start, end without the newline)
/// of the line it's on.
fn first_error_line<'a>(glsl: &str, log: &'a str) -> Option<(&'a str, usize, usize)> {
    let first = log.lines().find(|l| l.contains("error: "))?;
    let (place, message) = first.split_once("error: ")?;
    let logical: usize = place.split(':').nth(1)?.split('(').next()?.trim().parse().ok()?;
    let start = line_offset(glsl, logical)?;
    let end = start + glsl[start..].find('\n').unwrap_or(glsl.len() - start);
    Some((message, start, end))
}

/// Preprocessor lines HLSL's compiler lets through: an `#endif` with no
/// `#if` (dropped), and `#if` on a uniform's component (`#if
/// g_Texture0Resolution.x < …`), taken as 0 as an unknown name would be.
fn repair_preprocessor(glsl: &str, log: &str) -> Option<String> {
    let (message, start, end) = first_error_line(glsl, log)?;
    let line = glsl[start..end].trim_start();
    let replacement = if message.contains("#endif without #if") && line.starts_with("#endif") {
        String::new()
    } else if message.contains("syntax error") && line.contains('.') {
        if line.starts_with("#if ") {
            "#if 0".to_owned()
        } else if line.starts_with("#elif ") {
            "#elif 0".to_owned()
        } else {
            return None;
        }
    } else {
        return None;
    };
    Some(format!("{}{replacement}{}", &glsl[..start], &glsl[end..]))
}

/// `const float k = pow(u_Uniform, 2.0);`: HLSL allows a constant from
/// uniforms, GLSL doesn't. It becomes `#define k (pow(u_Uniform, 2.0))`.
fn repair_const_initializer(glsl: &str, log: &str) -> Option<String> {
    let (message, start, end) = first_error_line(glsl, log)?;
    let name = message.strip_prefix("initializer of const variable `")?.split('\'').next()?;
    let line = &glsl[start..end];
    let decl = line.trim_start().strip_prefix("const ")?;
    let (head, expr) = decl.split_once('=')?;
    if head.split_whitespace().last() != Some(name) {
        return None;
    }
    let expr = expr.trim().strip_suffix(';')?.trim();
    if expr.contains(';') {
        return None;
    }
    Some(format!("{}#define {name} ({expr}){}", &glsl[..start], &glsl[end..]))
}

/// `x *= (a < b) * 6.0;`: HLSL counts a comparison as 0 or 1. Bracketed
/// comparisons on the line become `float(a < b)`.
fn repair_bool_arithmetic(glsl: &str, log: &str) -> Option<String> {
    let (message, start, end) = first_error_line(glsl, log)?;
    if !message.starts_with("operands to arithmetic operators must be numeric") {
        return None;
    }
    let line = &glsl[start..end];
    let b = line.as_bytes();
    let mut wrap = Vec::new();
    for (i, &c) in b.iter().enumerate() {
        if c != b'(' {
            continue;
        }
        // Not a call or `if (`.
        let before = line[..i].trim_end();
        if before.ends_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_') {
            continue;
        }
        let mut depth = 0;
        let Some(close) = (i..b.len()).find(|&j| {
            match b[j] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            depth == 0
        }) else {
            continue;
        };
        let inner = &line[i + 1..close];
        let compares = ["<=", ">=", "==", "!=", "<", ">"].iter().any(|op| inner.contains(op)) && !inner.contains("<<") && !inner.contains(">>");
        if compares && !inner.contains('?') && !inner.contains("&&") && !inner.contains("||") {
            wrap.push(i);
        }
    }
    if wrap.is_empty() {
        return None;
    }
    let mut fixed = line.to_owned();
    for i in wrap.into_iter().rev() {
        fixed.insert_str(i, "float");
    }
    Some(format!("{}{fixed}{}", &glsl[..start], &glsl[end..]))
}

/// A fragment shader that writes to one of its inputs (`v_TexCoord.y =
/// 1.0 - v_TexCoord.y;`), as HLSL allows: the input is renamed, and a
/// variable of the old name copies it as `main` starts. Both changes stay on their
/// lines, so later errors still point at the right ones.
fn repair_written_input(glsl: &str, log: &str) -> Option<String> {
    let first = log.lines().find(|l| l.contains("error: "))?;
    let name = first.split_once("assignment to read-only variable '")?.1.split('\'').next()?;
    let mut at = 0;
    let (decl_start, decl_end, ty) = glsl.split_inclusive('\n').find_map(|line| {
        let start = at;
        at += line.len();
        let words: Vec<&str> = line.trim().trim_end_matches(';').split_whitespace().collect();
        match words[..] {
            ["in", ty, n] if n == name => Some((start, start + line.trim_end().len(), ty.to_owned())),
            _ => None,
        }
    })?;
    let main = glsl.find("void main()")?;
    let brace = main + glsl[main..].find('{')?;
    if brace < decl_end {
        return None;
    }
    Some(format!(
        "{}in {ty} {name}_wefin; {ty} {name};{}{{ {name} = {name}_wefin;{}",
        &glsl[..decl_start],
        &glsl[decl_end..brace],
        &glsl[brace + 1..]
    ))
}

/// `COMBO ? a : b` with an integer condition (a combo, usually), which HLSL
/// takes as true when non-zero: the condition becomes `bool(COMBO)`. The
/// compiler points at the condition's first character.
fn repair_ternary_condition(glsl: &str, log: &str) -> Option<String> {
    let first = log.lines().find(|l| l.contains(": error: "))?;
    let (place, message) = first.split_once(": error: ")?;
    if !message.starts_with("condition of `?:' must be scalar boolean") {
        return None;
    }
    let mut position = place.split(':').nth(1)?.split(['(', ')']);
    let logical: usize = position.next()?.parse().ok()?;
    let column: usize = position.next()?.parse().ok()?;
    let start = line_offset(glsl, logical)? + column.checked_sub(1)?;
    // The `?` that ends the condition, outside brackets.
    let mut depth = 0i32;
    let mut question = None;
    for (i, c) in glsl[start..].char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' if depth == 0 => return None,
            ')' | ']' => depth -= 1,
            '?' if depth == 0 => {
                question = Some(start + i);
                break;
            }
            ';' | '\n' | ',' if depth == 0 => return None,
            _ => {}
        }
    }
    let question = question?;
    let condition = glsl[start..question].trim_end();
    if condition.is_empty() || condition.starts_with("bool(") {
        return None;
    }
    Some(format!("{}bool({condition}) {}", &glsl[..start], &glsl[question..]))
}

/// Fragment inputs declared with another size than the vertex shader's
/// matching output (`out vec4 v_TexCoord;` and `in vec2 v_TexCoord;`).
/// Direct3D links those, and the missing components read as 0; GLSL won't.
///
/// Both sides rename the varying (`v_TexCoord_wef`), so they still link: the
/// vertex shader everywhere, and the fragment shader in its declaration,
/// which also declares a variable of the old name and size; `main` fills
/// that in first, widened with zeros or narrowed. Every line stays where
/// it was, so compile errors still point at the right ones.
fn match_varyings(vertex: &str, fragment: &str) -> (String, String) {
    let declared = |glsl: &str, keyword: &str| -> HashMap<String, usize> {
        // Only what the preprocessor keeps: a shader may declare a varying
        // in two branches with two sizes.
        let live = wescene::shader::live_lines(glsl, &BTreeMap::new());
        glsl.lines()
            .zip(live)
            .filter(|(_, live)| *live)
            .filter_map(|(l, _)| {
                let code = l.split("//").next().unwrap_or("");
                let mut words = code.trim().strip_suffix(';')?.split_whitespace().filter(|w| !matches!(*w, "lowp" | "mediump" | "highp"));
                (words.next()? == keyword).then_some(())?;
                let size = match words.next()? {
                    "float" => 1,
                    "vec2" => 2,
                    "vec3" => 3,
                    "vec4" => 4,
                    _ => return None,
                };
                let name = words.next()?;
                words.next().is_none().then(|| (name.to_owned(), size))
            })
            .collect()
    };
    let outputs = declared(vertex, "out");
    let type_of = |n: usize| if n == 1 { "float".to_owned() } else { format!("vec{n}") };
    let mut renamed = Vec::new();
    let mut copies = String::new();
    let mut out = String::with_capacity(fragment.len());
    let live = wescene::shader::live_lines(fragment, &BTreeMap::new());
    for (i, line) in fragment.split_inclusive('\n').enumerate() {
        let input = declared(line, "in").into_iter().next().filter(|_| live.get(i) != Some(&false));
        match input {
            Some((name, wanted)) if outputs.get(&name).is_some_and(|&have| have != wanted) => {
                let have = outputs[&name];
                let value = if wanted > have {
                    let zeros = vec!["0.0"; wanted - have].join(", ");
                    format!("{}({name}_wef, {zeros})", type_of(wanted))
                } else if wanted == 1 {
                    format!("{name}_wef.x")
                } else {
                    format!("{}({name}_wef)", type_of(wanted))
                };
                let newline = if line.ends_with('\n') { "\n" } else { "" };
                out.push_str(&format!("in {} {name}_wef; {} {name};{newline}", type_of(have), type_of(wanted)));
                copies.push_str(&format!(" {name} = {value};"));
                renamed.push(name);
            }
            _ => out.push_str(line),
        }
    }
    if renamed.is_empty() {
        return (vertex.to_owned(), fragment.to_owned());
    }
    // Fill the variables in as `main` starts.
    if let Some(brace) = out.find("void main(").and_then(|m| out[m..].find('{').map(|b| m + b)) {
        out.insert_str(brace + 1, &copies);
    }
    let mut vertex = vertex.to_owned();
    for name in &renamed {
        vertex = rename_word(&vertex, name, &format!("{name}_wef"));
    }
    (vertex, out)
}

/// `text` with each whole-word `from` as `to`.
fn rename_word(text: &str, from: &str, to: &str) -> String {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len() + 64);
    let mut rest = text;
    while let Some(at) = rest.find(from) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + from.len()..].chars().next();
        out.push_str(&rest[..at]);
        if before.is_some_and(is_word) || after.is_some_and(is_word) {
            out.push_str(from);
        } else {
            out.push_str(to);
        }
        rest = &rest[at + from.len()..];
    }
    out.push_str(rest);
    out
}

/// `int`, `uint` or `float` for a simple expression, if it can be told.
fn scalar_kind(glsl: &str, expr: &str) -> Option<&'static str> {
    let expr = expr.trim();
    if let Some(inner) = expr.strip_prefix('(') {
        let end = expression_end(inner, 0)?;
        return scalar_kind(glsl, &inner[..end]);
    }
    let literal = |t: &str| -> Option<&'static str> {
        let t = t.trim();
        if t.is_empty() || !t.as_bytes()[0].is_ascii_digit() && !t.starts_with('.') {
            return None;
        }
        Some(if t.ends_with(['u', 'U']) {
            "uint"
        } else if t.contains(['.', 'e', 'E']) || t.ends_with(['f', 'F']) {
            "float"
        } else {
            "int"
        })
    };
    if let Some(kind) = literal(expr) {
        return Some(kind);
    }
    if !expr.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    // `#define NAME 64`.
    for line in glsl.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("#define ")
            && let Some((name, value)) = rest.trim().split_once(char::is_whitespace)
            && name == expr
        {
            return literal(value.split("//").next().unwrap_or(""));
        }
    }
    let mut found = None;
    for ty in ["int", "uint", "float"] {
        let pattern = format!("{ty} {expr}");
        for (i, _) in glsl.match_indices(&pattern) {
            let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
            if boundary(glsl[..i].chars().last()) && boundary(glsl[i + pattern.len()..].chars().next()) {
                if found.is_some_and(|f| f != ty) {
                    return None;
                }
                found = Some(ty);
            }
        }
    }
    found
}

/// Where a primary expression starting at `at` ends: a parenthesised
/// expression, a number, or a name with any call, swizzle and index.
fn expression_end(glsl: &str, at: usize) -> Option<usize> {
    let b = glsl.as_bytes();
    let matching = |open: usize, o: u8, c: u8| -> Option<usize> {
        let mut depth = 0;
        for (i, &ch) in b[open..].iter().enumerate() {
            if ch == o {
                depth += 1;
            } else if ch == c {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i + 1);
                }
            } else if ch == b';' || ch == b'\n' {
                return None;
            }
        }
        None
    };
    let word = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.');
    let mut end = match b.get(at)? {
        b'(' => matching(at, b'(', b')')?,
        c if c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.' => {
            let mut e = at;
            while word(e) {
                e += 1;
            }
            if b.get(e) == Some(&b'(') { matching(e, b'(', b')')? } else { e }
        }
        _ => return None,
    };
    loop {
        match b.get(end) {
            Some(b'[') => end = matching(end, b'[', b']')?,
            Some(b'.') => {
                end += 1;
                while word(end) {
                    end += 1;
                }
            }
            _ => return Some(end),
        }
    }
}

/// A simple operand at `at`: a name, or a call, then any swizzle. Its end
/// and vector size, if known.
fn operand(glsl: &str, at: usize) -> Option<(usize, usize)> {
    let b = glsl.as_bytes();
    let word = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
    let mut end = at;
    while word(end) {
        end += 1;
    }
    let name = &glsl[at..end];
    if name.is_empty() || name.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    let mut size = if b.get(end) == Some(&b'(') {
        let mut depth = 0;
        for (i, c) in glsl[end..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end += i + 1;
                        break;
                    }
                }
                '\n' | ';' => return None,
                _ => {}
            }
        }
        match name {
            "vec2" | "float2" | "CAST2" => 2,
            "vec3" | "float3" | "CAST3" => 3,
            "vec4" | "float4" | "CAST4" => 4,
            "float" | "CASTF" => 1,
            _ => return None,
        }
    } else {
        declared_size(glsl, name)?
    };
    if b.get(end) == Some(&b'.') {
        let swizzle = end + 1;
        let mut e = swizzle;
        while b.get(e).is_some_and(|c| b"xyzwrgba".contains(c)) {
            e += 1;
        }
        if e == swizzle || word(e) {
            return None;
        }
        size = e - swizzle;
        end = e;
    }
    Some((end, size))
}

/// The vector size `name` is declared with, if it's declared once.
fn declared_size(glsl: &str, name: &str) -> Option<usize> {
    let mut found = None;
    for (ty, size) in [("float", 1), ("vec2", 2), ("vec3", 3), ("vec4", 4)] {
        let pattern = format!("{ty} {name}");
        for (i, _) in glsl.match_indices(&pattern) {
            let before = glsl[..i].chars().last();
            let after = glsl[i + pattern.len()..].chars().next();
            let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
            if boundary(before) && boundary(after) {
                if found.is_some_and(|f| f != size) {
                    return None;
                }
                found = Some(size);
            }
        }
    }
    found
}

/// The first plain `=` (not `==`, `<=`, `+=`...).
fn find_assign(text: &str) -> Option<usize> {
    let b = text.as_bytes();
    (0..b.len()).find(|&i| {
        b[i] == b'='
            && b.get(i + 1) != Some(&b'=')
            && !(i > 0 && matches!(b[i - 1], b'=' | b'<' | b'>' | b'!' | b'+' | b'-' | b'*' | b'/' | b'%' | b'&' | b'|' | b'^'))
    })
}

/// `expr` of GLSL type `from` as type `to`, as HLSL would convert it:
/// narrower vectors keep their first components, wider ones get zeros.
fn convert(expr: &str, from: &str, to: &str) -> String {
    let size = |t: &str| t.chars().last().and_then(|c| c.to_digit(10)).filter(|_| t.contains("vec")).unwrap_or(1) as usize;
    let (n_from, n_to) = (size(from), size(to));
    if n_from > 1 && n_to > n_from {
        let zeros = vec!["0.0"; n_to - n_from].join(", ");
        format!("{to}({expr}, {zeros})")
    } else {
        format!("{to}({expr})")
    }
}

/// Byte offset of the line the compiler calls `logical`, counting from the
/// first `#line` directive (the prelude before it isn't numbered).
fn line_offset(glsl: &str, logical: usize) -> Option<usize> {
    // `#line` in a branch the preprocessor leaves out doesn't count.
    let live = wescene::shader::live_lines(glsl, &BTreeMap::new());
    let mut current: Option<usize> = None;
    let mut offset = 0;
    for (i, line) in glsl.split_inclusive('\n').enumerate() {
        if let Some(n) = line.trim().strip_prefix("#line ") {
            if live.get(i) == Some(&false) {
                offset += line.len();
                current = current.map(|c| c + 1);
                continue;
            }
            current = n.trim().parse().ok();
        } else if let Some(c) = current {
            if c == logical {
                return Some(offset);
            }
            current = Some(c + 1);
        }
        offset += line.len();
    }
    None
}

/// Compiles `source` with `defines`.
pub fn compile(gl: &glow::Context, source: Arc<ShaderSource>, defines: BTreeMap<String, i64>) -> Result<Program, CompileError> {
    let err = |stage: &'static str, log: String| CompileError { shader: source.name.clone(), stage, log };
    unsafe {
        let program = gl.create_program().map_err(|e| err("program", e))?;
        let mut shaders = Vec::new();
        let (vertex, fragment) = match_varyings(&source.glsl(Stage::Vertex, &defines), &source.glsl(Stage::Fragment, &defines));
        for (glsl, kind, label) in [(vertex, glow::VERTEX_SHADER, "vertex"), (fragment, glow::FRAGMENT_SHADER, "fragment")] {
            let shader = gl.create_shader(kind).map_err(|e| err(label, e))?;
            let mut glsl = glsl;
            let mut repairs = 0;
            loop {
                gl.shader_source(shader, &glsl);
                gl.compile_shader(shader);
                if gl.get_shader_compile_status(shader) || repairs >= MAX_REPAIRS {
                    break;
                }
                match repair(&glsl, &gl.get_shader_info_log(shader)) {
                    Some(fixed) => {
                        glsl = fixed;
                        repairs += 1;
                    }
                    None => break,
                }
            }
            // WERENDER_SHADERS=DIR keeps every shader as compiled.
            if let Some(dir) = std::env::var_os("WERENDER_SHADERS") {
                let file = format!("{}.{label}.glsl", source.name.replace('/', "_"));
                let _ = std::fs::write(std::path::Path::new(&dir).join(file), &glsl);
            }
            if !gl.get_shader_compile_status(shader) {
                let log = gl.get_shader_info_log(shader);
                // For working out why: WERENDER_DUMP=dir keeps what failed.
                if let Some(dir) = std::env::var_os("WERENDER_DUMP") {
                    let file = format!("{}.{label}.glsl", source.name.replace('/', "_"));
                    let _ = std::fs::write(std::path::Path::new(&dir).join(file), format!("{glsl}\n/* {log} */\n"));
                }
                gl.delete_shader(shader);
                for s in shaders {
                    gl.delete_shader(s);
                }
                gl.delete_program(program);
                return Err(err(label, log));
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
        for (name, location) in ATTRIBUTES {
            gl.bind_attrib_location(program, *location, name);
        }
        gl.bind_frag_data_location(program, 0, wescene::shader::FRAG_OUTPUT);
        gl.link_program(program);
        for s in shaders {
            gl.detach_shader(program, s);
            gl.delete_shader(s);
        }
        if !gl.get_program_link_status(program) {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(err("link", log));
        }
        let uses_audio = (0..gl.get_active_uniforms(program))
            .any(|i| gl.get_active_uniform(program, i).is_some_and(|u| u.name.starts_with("g_AudioSpectrum")));
        Ok(Program { program, source, defines, uses_audio, locations: HashMap::new() })
    }
}

/// Programs by shader name and combos, and sources by name.
#[derive(Default)]
pub struct Programs {
    /// Defined for every shader, unless a combo sets them (`HDR`).
    globals: BTreeMap<String, i64>,
    sources: HashMap<String, Result<Arc<ShaderSource>, String>>,
    programs: HashMap<(String, BTreeMap<String, i64>), Result<Program, String>>,
}

impl Programs {
    /// Programs that all have `globals` defined, unless a combo sets them.
    pub fn with_globals(globals: BTreeMap<String, i64>) -> Programs {
        Programs { globals, ..Programs::default() }
    }

    pub fn source(&mut self, assets: &Assets, name: &str) -> Result<Arc<ShaderSource>, String> {
        self.sources
            .entry(name.to_owned())
            .or_insert_with(|| ShaderSource::load(assets, name).map(fix_known_bugs).map(Arc::new).map_err(|e| e.to_string()))
            .clone()
    }

    /// The program for `name` with `combos` set over the shader's defaults.
    pub fn get(
        &mut self,
        gl: &glow::Context,
        assets: &Assets,
        name: &str,
        combos: &BTreeMap<String, i64>,
    ) -> Result<&mut Program, String> {
        let source = self.source(assets, name)?;
        let mut defines = source.defines(combos);
        for (k, v) in &self.globals {
            defines.entry(k.clone()).or_insert(*v);
        }
        let key = (name.to_owned(), defines.clone());
        self.programs
            .entry(key)
            .or_insert_with(|| compile(gl, source, defines).map_err(|e| e.to_string()))
            .as_mut()
            .map_err(|e| e.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_mixed_scalars() {
        let glsl = "#define RESOLUTION 64\nuint u = 1u;\n#line 1\nuint b = (u + 1) % RESOLUTION;\nfloat c = v * 2;\n";
        let log = |l: usize, c: usize| format!("0:{l}({c}): error: could not implicitly convert operands to arithmetic operator");
        let once = repair(glsl, &log(1, 11)).unwrap();
        assert!(once.contains("uint b = (u + uint(1)) % RESOLUTION;"), "{once}");
        let modulus = "0:1(10): error: could not implicitly convert operands to modulus (%) operator";
        let twice = repair(&once, modulus).unwrap();
        assert!(twice.contains("uint b = (u + uint(1)) % uint(RESOLUTION);"), "{twice}");
        // `v` isn't declared: left alone.
        assert!(repair(glsl, &log(2, 11)).is_none());
    }

    #[test]
    fn skips_line_directives_that_are_left_out() {
        let glsl = "#define A 0\n#line 1\nx\n#if A\n#line 50\ny\n#endif\nz\n";
        // z is logical line 6: the #line 50 isn't seen.
        assert_eq!(line_offset(glsl, 6), glsl.find("z"));
        assert_eq!(line_offset(glsl, 1), glsl.find("x"));
    }

    #[test]
    fn repairs_what_hlsl_lets_through() {
        let glsl = "#line 1\nconst float k = pow(u.x / u.y, 2.0);\n\tdepth *= (depth < limit) * 6.0;\n#if g_Res.x < g_Res.y\n#endif\n#endif\n";
        let fixed = repair(glsl, "0:1(1): error: initializer of const variable `k' must be a constant expression\n").unwrap();
        assert!(fixed.contains("\n#define k (pow(u.x / u.y, 2.0))\n"), "{fixed}");
        let fixed = repair(glsl, "0:2(11): error: operands to arithmetic operators must be numeric\n").unwrap();
        assert!(fixed.contains("\tdepth *= float(depth < limit) * 6.0;"), "{fixed}");
        let fixed = repair(glsl, "0:3(10): preprocessor error: syntax error, unexpected '.'\n").unwrap();
        assert!(fixed.contains("\n#if 0\n"), "{fixed}");
        let fixed = repair(glsl, "0:5(1): preprocessor error: #endif without #if\n").unwrap();
        assert!(fixed.ends_with("#endif\n\n"), "{fixed:?}");
    }

    #[test]
    fn repairs_one_declarator_of_several() {
        let glsl = "#line 1\n    vec2 radial = 0.0, tangential = f(1.0, 2.0), center = (g - 0.5);\n";
        let fixed = repair(glsl, "0:1(10): error: initializer of type float cannot be assigned to variable of type vec2\n").unwrap();
        assert!(fixed.contains("vec2 radial = vec2(0.0), tangential = f(1.0, 2.0), center = (g - 0.5);"), "{fixed}");
        let fixed = repair(&fixed, "0:1(5): error: initializer of type float cannot be assigned to variable of type vec2\n").unwrap();
        assert!(fixed.contains("vec2 radial = vec2(0.0), tangential = vec2(f(1.0, 2.0)), center = (g - 0.5);"), "{fixed}");
    }

    #[test]
    fn repairs_written_inputs() {
        let glsl = "#line 1\nin vec2 v_TexCoord;\nvoid main() {\n\tv_TexCoord.y = 1.0 - v_TexCoord.y;\n}\n";
        let fixed = repair(glsl, "0:3(2): error: assignment to read-only variable 'v_TexCoord'\n").unwrap();
        assert_eq!(fixed, "#line 1\nin vec2 v_TexCoord_wefin; vec2 v_TexCoord;\nvoid main() { v_TexCoord = v_TexCoord_wefin;\n\tv_TexCoord.y = 1.0 - v_TexCoord.y;\n}\n");
    }

    #[test]
    fn repairs_integer_ternary_conditions() {
        let glsl = "#line 1\n\tmask = INVERT ? 1.0 - mask : mask;\n\tvec3 c = f(LINEAR ? pow(a, b) : a);\n";
        let fixed = repair(glsl, "0:1(9): error: condition of `?:' must be scalar boolean\n").unwrap();
        assert!(fixed.contains("\tmask = bool(INVERT) ? 1.0 - mask : mask;"), "{fixed}");
        let fixed = repair(glsl, "0:2(13): error: condition of `?:' must be scalar boolean\n").unwrap();
        assert!(fixed.contains("f(bool(LINEAR) ? pow(a, b) : a)"), "{fixed}");
    }

    #[test]
    fn repairs_wide_texture_coordinates() {
        let glsl = "#line 1\n\tfloat a = texSample2D(g_Texture0, v_TexCoord).r;\n\tvec4 b = texture(t, f(x, y), 2.0);\n";
        let fixed = repair(glsl, "0:1(17): error: no matching function for call to `texture(sampler2D, vec4)'; candidates are:").unwrap();
        assert!(fixed.contains("texSample2D(g_Texture0, vec2(v_TexCoord)).r"), "{fixed}");
        let fixed = repair(glsl, "0:2(11): error: no matching function for call to `texture(sampler2D, vec3, float)'; candidates are:");
        assert!(fixed.is_none(), "{fixed:?}");
        let fixed = repair(glsl, "0:2(11): error: no matching function for call to `texture(sampler2D, vec3)'; candidates are:").unwrap();
        assert!(fixed.contains("texture(t, vec2(f(x, y)), 2.0)"), "{fixed}");
    }

    #[test]
    fn matches_varying_sizes() {
        let vertex = "#define SHEET 0\n#if SHEET\nout vec4 v_TexCoord;\n#else\nout vec2 v_TexCoord;\n#endif\nout vec4 v_Color;\nout vec4 v_Wide;\nvoid main() {\n\tv_TexCoord.xy = a_TexCoord; v_Wide = v_Color; v_TexCoordX = 1.0;\n}\n";
        let fragment = "#if 0\nin vec2 v_Wide;\n#endif\nin vec4 v_TexCoord;\nin vec4 v_Color;\nin vec2 v_Wide;\nin vec3 v_Other;\nvoid main() {\n\tf(v_TexCoord);\n}\n";
        let (vertex, fragment) = match_varyings(vertex, fragment);
        assert_eq!(
            fragment,
            "#if 0\nin vec2 v_Wide;\n#endif\nin vec2 v_TexCoord_wef; vec4 v_TexCoord;\nin vec4 v_Color;\nin vec4 v_Wide_wef; vec2 v_Wide;\nin vec3 v_Other;\n\
             void main() { v_TexCoord = vec4(v_TexCoord_wef, 0.0, 0.0); v_Wide = vec2(v_Wide_wef);\n\tf(v_TexCoord);\n}\n"
        );
        // The outputs take the same names, and nothing else changes.
        assert!(vertex.contains("#if SHEET\nout vec4 v_TexCoord_wef;\n#else\nout vec2 v_TexCoord_wef;\n"), "{vertex}");
        assert!(vertex.contains("\tv_TexCoord_wef.xy = a_TexCoord; v_Wide_wef = v_Color; v_TexCoordX = 1.0;"), "{vertex}");
        // Sizes that agree leave both as they were.
        let same = ("out vec2 v_T;\n", "in vec2 v_T;\nvoid main() {}\n");
        assert_eq!(match_varyings(same.0, same.1), (same.0.to_owned(), same.1.to_owned()));
    }

    #[test]
    fn repairs_compound_assignment() {
        let glsl = "#line 1\n\tbar *= wef_step(d, 1 - s);\n";
        let fixed = repair(glsl, "0:1(2): error: could not implicitly convert float to int").unwrap();
        assert!(fixed.contains("\tbar = int(float(bar) * (wef_step(d, 1 - s)));"), "{fixed}");
        assert!(repair(glsl, "0:1(2): error: could not implicitly convert float to vec2").is_none());
    }

    #[test]
    fn repairs_float_modulo() {
        let glsl = "#line 1\nfloat f = 3.5;\nuint a = frequency % RESOLUTION;\nfloat b = (x + 1.0) % m[2].y;\n";
        let fixed = repair(glsl, "0:2(10): error: LHS of operator % must be an integer").unwrap();
        assert!(fixed.contains("uint a = fmod(float(frequency), float(RESOLUTION));"), "{fixed}");
        let fixed = repair(glsl, "0:3(11): error: LHS of operator % must be an integer").unwrap();
        assert!(fixed.contains("float b = fmod(float((x + 1.0)), float(m[2].y));"), "{fixed}");
        // Not at a `%`: left alone.
        assert!(repair(glsl, "0:1(11): error: LHS of operator % must be an integer").is_none());
    }

    #[test]
    fn repairs_arithmetic_on_different_sizes() {
        let glsl = "uniform float u_o;\nin vec3 v_T;\n#line 1\nvoid main() {\nfloat s = length(abs(v_T - CAST2(u_o)) * 1.0);\n}\n";
        let log = "0:2(22): error: vector size mismatch for arithmetic operator\n0:2(18): error: no matching function for call to `abs(error)'";
        let fixed = repair(glsl, log).unwrap();
        assert!(fixed.contains("abs(vec2(v_T) - CAST2(u_o))"), "{fixed}");
        // Swizzles count, and unknown names are left alone.
        let glsl = "in vec4 c;\n#line 1\nvec2 x = c.xyz * vec2(1.0);\nvec2 y = f(c) * vec2(1.0);\n";
        assert!(repair(glsl, "0:1(10): error: vector size mismatch for arithmetic operator").unwrap().contains("vec2(c.xyz) * vec2(1.0)"));
        assert!(repair(glsl, "0:2(10): error: vector size mismatch for arithmetic operator").is_none());
    }

    #[test]
    fn repairs_initializers_by_line() {
        let glsl = "#version 330 core\nprelude;\n#line 1\nvoid main() {\n  vec3 c = texture(t,\n    uv);\n  int n = 2.0;\n}\n";
        let fixed = repair(glsl, "0:2(3): error: initializer of type vec4 cannot be assigned to variable of type vec3\n").unwrap();
        assert!(fixed.contains("vec3 c = vec3(texture(t,\n    uv));"), "{fixed}");
        let fixed = repair(&fixed, "0:4(3): error: initializer of type float cannot be assigned to variable of type int").unwrap();
        assert!(fixed.contains("int n = int(2.0);"), "{fixed}");
        assert_eq!(repair(glsl, "0:2(3): error: something else"), None);
        let glsl = "#line 1\nvoid main() {\n  if (a <= b) uv = texture(t, x);\n  w = v2;\n}\n";
        let fixed = repair(glsl, "0:2(3): error: value of type vec4 cannot be assigned to variable of type vec2").unwrap();
        assert!(fixed.contains("if (a <= b) uv = vec2(texture(t, x));"), "{fixed}");
        let call = "#line 1\nvoid main() {\n  vec2 r = rotateVec2(texture(t, uv), 0.5);\n}\n";
        let log = "0:2(12): error: no matching function for call to `rotateVec2(vec4, float)'; candidates are:\n0:2(12): error:    vec2 rotateVec2(vec2, float)\n0:2(12): error: operands to arithmetic operators must be numeric\n";
        let fixed = repair(call, log).unwrap();
        assert!(fixed.contains("rotateVec2(vec2(texture(t, uv)), 0.5)"), "{fixed}");
        let fixed = repair(glsl, "0:3(3): error: value of type vec2 cannot be assigned to variable of type vec4").unwrap();
        assert!(fixed.contains("w = vec4(v2, 0.0, 0.0);"), "{fixed}");
    }
}
