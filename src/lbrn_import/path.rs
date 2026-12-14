use super::model::*;
use kurbo::{BezPath, Point};
use roxmltree::Node;

#[derive(Clone, Copy, Debug)]
struct Vertex {
    point: Point,
    outgoing: Option<Point>,
    incoming: Option<Point>,
}

/// Strict numeric scanner for LBRN's concatenated vertex/primitive records.
/// Unknown suffixes are errors, never regex-skipped fragments.
struct Scanner<'a> {
    text: &'a str,
    pos: usize,
}
impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }
    fn whitespace(&mut self) {
        while self
            .text
            .as_bytes()
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.pos += 1;
        }
    }
    fn take(&mut self, token: &str) -> bool {
        self.whitespace();
        if self.text[self.pos..].starts_with(token) {
            self.pos += token.len();
            true
        } else {
            false
        }
    }
    fn done(&mut self) -> bool {
        self.whitespace();
        self.pos == self.text.len()
    }
    fn number(&mut self) -> Result<f64> {
        self.whitespace();
        let start = self.pos;
        let bytes = self.text.as_bytes();
        if bytes
            .get(self.pos)
            .is_some_and(|b| matches!(*b, b'+' | b'-'))
        {
            self.pos += 1;
        }
        let mut digits = 0;
        while bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
            digits += 1;
        }
        if bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            return Err(ReadError::invalid("Expected a LBRN numeric coordinate"));
        }
        if bytes
            .get(self.pos)
            .is_some_and(|b| matches!(*b, b'e' | b'E'))
        {
            self.pos += 1;
            if bytes
                .get(self.pos)
                .is_some_and(|b| matches!(*b, b'+' | b'-'))
            {
                self.pos += 1;
            }
            let exponent = self.pos;
            while bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if exponent == self.pos {
                return Err(ReadError::invalid("Invalid LBRN exponent"));
            }
        }
        finite(&self.text[start..self.pos])
    }
    fn index(&mut self) -> Result<usize> {
        self.whitespace();
        let start = self.pos;
        while self
            .text
            .as_bytes()
            .get(self.pos)
            .is_some_and(u8::is_ascii_digit)
        {
            self.pos += 1;
        }
        self.text[start..self.pos]
            .parse()
            .map_err(|_| ReadError::invalid("Invalid LBRN primitive index"))
    }
}
pub(super) fn finite(text: &str) -> Result<f64> {
    let value: f64 = text
        .trim()
        .parse()
        .map_err(|_| ReadError::invalid("Invalid LBRN finite number"))?;
    if !value.is_finite() || value.abs() > 1e9 {
        return Err(ReadError::invalid(
            "LBRN number outside supported finite range",
        ));
    }
    Ok(value)
}
pub(super) fn attribute(node: Node<'_, '_>, name: &str) -> Result<f64> {
    finite(node.attribute(name).ok_or_else(|| {
        ReadError::invalid(format!("Missing {name} on {}", node.tag_name().name()))
    })?)
}
fn handle(x: Option<f64>, y: Option<f64>) -> Result<Option<Point>> {
    match (x, y) {
        (Some(x), Some(y)) => Ok(Some(Point::new(x, y))),
        (None, None) | (Some(1.), None) => Ok(None), // Documented compact no-handle sentinel.
        _ => Err(ReadError::invalid("Incomplete LBRN control point")),
    }
}
fn vertices(
    text: &str,
    budget: &mut Budget<'_>,
    closed_lines: bool,
    unused_control: &mut bool,
) -> Result<Vec<Vertex>> {
    let mut count = 0;
    for chunk in text.as_bytes().chunks(64 * 1024) {
        checkpoint(budget.cancel)?;
        count += chunk.iter().filter(|b| **b == b'V').count();
    }
    if count > budget.limits.path_operations {
        return Err(ReadError::new(
            ErrorKind::Limit,
            "LBRN vertex limit exceeded",
        ));
    }
    budget.reserve(count.saturating_mul(std::mem::size_of::<Vertex>()))?;
    let mut out = Vec::with_capacity(count);
    let mut scanner = Scanner::new(text);
    while !scanner.done() {
        checkpoint(budget.cancel)?;
        if !scanner.take("V") {
            return Err(ReadError::invalid(format!(
                "Unknown LBRN vertex token at VertList byte {}",
                scanner.pos + 1
            )));
        }
        let point = Point::new(scanner.number()?, scanner.number()?);
        let mut handles = [None; 4];
        loop {
            let key = ["c0x", "c0y", "c1x", "c1y"]
                .iter()
                .position(|key| scanner.text[scanner.pos..].trim_start().starts_with(key));
            let Some(key) = key else {
                break;
            };
            scanner.take(["c0x", "c0y", "c1x", "c1y"][key]);
            if handles[key].replace(scanner.number()?).is_some() {
                return Err(ReadError::invalid("Duplicate LBRN handle coordinate"));
            }
        }
        // LineClosed has no cubic spans. Re-validate shared vertices per consumer.
        if closed_lines {
            for pair in handles.chunks_exact_mut(2) {
                if pair[0].is_some_and(|x| x != 1.) && pair[1].is_none() {
                    pair[0] = None;
                    *unused_control = true;
                }
            }
        }
        out.push(Vertex {
            point,
            outgoing: handle(handles[0], handles[1])?,
            incoming: handle(handles[2], handles[3])?,
        });
        // A single smooth-node suffix changes no explicit control coordinates.
        scanner.take("S");
    }
    Ok(out)
}

pub(super) fn decode(
    node: Node<'_, '_>,
    vertex_text: Option<&str>,
    primitive_text: Option<&str>,
    budget: &mut Budget<'_>,
) -> Result<(BezPath, bool)> {
    let mut unused_control = false;
    let legacy = node
        .children()
        .any(|n| n.has_tag_name("V") || n.has_tag_name("P"));
    if (vertex_text.is_some() && legacy) || (vertex_text.is_none() && primitive_text.is_some()) {
        return Err(ReadError::invalid(
            "Mixed or incomplete LBRN path encodings",
        ));
    }
    let (verts, primitives) = if let Some(text) = vertex_text {
        (
            vertices(
                text,
                budget,
                primitive_text.is_some_and(|p| p.trim() == "LineClosed"),
                &mut unused_control,
            )?,
            primitive_text
                .ok_or_else(|| ReadError::invalid("Missing LBRN primitive list"))?
                .trim(),
        )
    } else {
        let count = node.children().filter(|n| n.has_tag_name("V")).count();
        if count > budget.limits.path_operations {
            return Err(ReadError::new(
                ErrorKind::Limit,
                "Legacy vertex limit exceeded",
            ));
        }
        budget.reserve(count.saturating_mul(std::mem::size_of::<Vertex>()))?;
        let mut verts = Vec::with_capacity(count);
        for v in node.children().filter(|n| n.has_tag_name("V")) {
            checkpoint(budget.cancel)?;
            let opt = |name| v.attribute(name).map(finite).transpose();
            verts.push(Vertex {
                point: Point::new(attribute(v, "vx")?, attribute(v, "vy")?),
                outgoing: handle(opt("c0x")?, opt("c0y")?)?,
                incoming: handle(opt("c1x")?, opt("c1y")?)?,
            });
        }
        (verts, "")
    };
    if verts.len() < 2 {
        return Err(ReadError::invalid(
            "LBRN path requires at least two vertices",
        ));
    }
    let max_prims = if vertex_text.is_none() {
        node.children().filter(|n| n.has_tag_name("P")).count()
    } else if matches!(primitives, "LineOpen" | "LineClosed") {
        verts.len()
    } else {
        let mut count = 0;
        for chunk in primitives.as_bytes().chunks(64 * 1024) {
            checkpoint(budget.cancel)?;
            count += chunk.iter().filter(|b| matches!(**b, b'L' | b'B')).count();
        }
        count
    };
    if max_prims > budget.limits.path_operations {
        return Err(ReadError::new(
            ErrorKind::Limit,
            "Primitive count exceeds object limit",
        ));
    }
    budget.reserve(max_prims.saturating_mul(std::mem::size_of::<(u8, usize, usize)>()))?;
    let mut prims = Vec::with_capacity(max_prims);
    if vertex_text.is_none() {
        for p in node.children().filter(|n| n.has_tag_name("P")) {
            checkpoint(budget.cancel)?;
            if prims.len() >= budget.limits.path_operations {
                return Err(ReadError::new(ErrorKind::Limit, "Primitive limit exceeded"));
            }
            let t = p
                .attribute("T")
                .ok_or_else(|| ReadError::invalid("Missing legacy primitive type"))?;
            let index = |name| {
                p.attribute(name)
                    .ok_or_else(|| ReadError::invalid("Missing legacy index"))?
                    .parse::<usize>()
                    .map_err(|_| ReadError::invalid("Invalid legacy index"))
            };
            let kind = match t {
                "L" => b'L',
                "B" => b'B',
                _ => return Err(ReadError::invalid("Unknown legacy primitive type")),
            };
            prims.push((kind, index("p0")?, index("p1")?));
        }
    } else if matches!(primitives, "LineOpen" | "LineClosed") {
        for i in 1..verts.len() {
            prims.push((b'L', i - 1, i));
        }
        if primitives == "LineClosed" {
            prims.push((b'L', verts.len() - 1, 0));
        }
    } else {
        let mut scanner = Scanner::new(primitives);
        while !scanner.done() {
            checkpoint(budget.cancel)?;
            if prims.len() >= budget.limits.path_operations {
                return Err(ReadError::new(ErrorKind::Limit, "Primitive limit exceeded"));
            }
            let t = if scanner.take("L") {
                b'L'
            } else if scanner.take("B") {
                b'B'
            } else {
                return Err(ReadError::invalid("Unsupported LBRN primitive token"));
            };
            let a = scanner.index()?;
            let b = scanner.index()?;
            prims.push((t, a, b));
        }
    }
    if prims.is_empty() {
        return Err(ReadError::invalid("Empty or implicit LBRN path topology"));
    }
    // Each source primitive may need a MoveTo and a ClosePath as well as its span.
    budget.reserve(
        prims
            .len()
            .checked_mul(12 * std::mem::size_of::<kurbo::PathEl>())
            .ok_or_else(|| ReadError::invalid("Path allocation overflow"))?,
    )?;
    let mut path = BezPath::new();
    let mut current = None;
    let mut start = 0;
    for (kind, a, b) in prims {
        checkpoint(budget.cancel)?;
        let va = verts
            .get(a)
            .ok_or_else(|| ReadError::invalid("LBRN primitive start index out of range"))?;
        let vb = verts
            .get(b)
            .ok_or_else(|| ReadError::invalid("LBRN primitive end index out of range"))?;
        if current != Some(a) {
            path.move_to(va.point);
            start = a;
        }
        match kind {
            b'L' => path.line_to(vb.point),
            b'B' => {
                if va.outgoing.is_none() && vb.incoming.is_none() {
                    return Err(ReadError::invalid("Cubic has no LBRN control points"));
                }
                path.curve_to(
                    va.outgoing.unwrap_or(va.point),
                    vb.incoming.unwrap_or(vb.point),
                    vb.point,
                );
            }
            _ => return Err(ReadError::invalid("Unsupported legacy primitive")),
        }
        current = Some(b);
        if b == start {
            path.close_path();
            current = None;
        }
    }
    budget.operations(path.elements().len())?;
    Ok((path, unused_control))
}
