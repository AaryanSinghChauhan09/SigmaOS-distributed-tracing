#![forbid(unsafe_code)]
//! SigmaOS-distributed-tracing — trace context & span model.
//!
//! Implements W3C Trace Context (traceparent/tracestate) parsing,
//! span lifecycle, parent-child linking, deterministic trace-id
//! generation, sampling decision, and OTLP-style JSON export.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TraceId(pub [u8; 16]);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SpanId(pub [u8; 8]);

/// W3C traceparent: "00-<32hex>-<16hex>-<2hex flags>"
#[derive(Debug, Clone)]
pub struct TraceContext {
    pub trace_id: TraceId,
    pub span_id: SpanId,
    pub trace_flags: u8,
    pub tracestate: Option<String>,
}

impl TraceContext {
    pub fn sampled(&self) -> bool {
        self.trace_flags & 0x01 != 0
    }
    pub fn to_traceparent(&self) -> String {
        let tid: String = self.trace_id.0.iter().map(|b| format!("{b:02x}")).collect();
        let sid: String = self.span_id.0.iter().map(|b| format!("{b:02x}")).collect();
        format!("00-{tid}-{sid}-{:02x}", self.trace_flags)
    }
}

/// Parse W3C traceparent header. Returns None on malformed input.
pub fn parse_traceparent(s: &str) -> Option<TraceContext> {
    let s = s.trim();
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 4 {
        return None;
    }
    let version = u8::from_str_radix(parts[0], 16).ok()?;
    // only v00 has the 4-part layout we parse; other versions may add fields
    if version != 0 {
        return None;
    }
    if parts[1].len() != 32 || parts[2].len() != 16 {
        return None;
    }
    let tid_bytes = hex_to_bytes(parts[1])?;
    let sid_bytes = hex_to_bytes(parts[2])?;
    if tid_bytes.len() != 16 || sid_bytes.len() != 8 {
        return None;
    }
    // All-zero IDs are invalid per spec
    if tid_bytes.iter().all(|&b| b == 0) || sid_bytes.iter().all(|&b| b == 0) {
        return None;
    }
    let flags = u8::from_str_radix(parts[3], 16).ok()?;
    let mut tid = [0u8; 16];
    let mut sid = [0u8; 8];
    tid.copy_from_slice(&tid_bytes);
    sid.copy_from_slice(&sid_bytes);
    Some(TraceContext {
        trace_id: TraceId(tid),
        span_id: SpanId(sid),
        trace_flags: flags,
        tracestate: None,
    })
}

fn hex_to_bytes(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// Deterministic trace/span id from seed bytes (test-friendly).
pub fn ids_from_seed(seed: &[u8]) -> (TraceId, SpanId) {
    let mut tid = [0u8; 16];
    let mut sid = [0u8; 8];
    for (i, b) in tid.iter_mut().enumerate() {
        *b = seed.get(i % seed.len().max(1)).copied().unwrap_or(0) ^ (i as u8).wrapping_mul(31);
    }
    // ensure nonzero
    if tid.iter().all(|&b| b == 0) {
        tid[0] = 1;
    }
    for (i, b) in sid.iter_mut().enumerate() {
        *b = seed.get((i + 7) % seed.len().max(1)).copied().unwrap_or(0)
            ^ (i as u8).wrapping_mul(17);
    }
    if sid.iter().all(|&b| b == 0) {
        sid[0] = 1;
    }
    (TraceId(tid), SpanId(sid))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Internal,
    Server,
    Client,
    Producer,
    Consumer,
}

#[derive(Debug, Clone)]
pub struct Span {
    pub trace_id: TraceId,
    pub span_id: SpanId,
    pub parent_span_id: Option<SpanId>,
    pub name: String,
    pub kind: SpanKind,
    pub start_ns: u64,
    pub end_ns: Option<u64>,
    pub attributes: BTreeMap<String, String>,
    pub status_code: u8, // 0 unset, 1 ok, 2 error
    pub status_message: Option<String>,
}

impl Span {
    pub fn duration_ns(&self) -> Option<u64> {
        self.end_ns.map(|e| e.saturating_sub(self.start_ns))
    }
    pub fn is_error(&self) -> bool {
        self.status_code == 2
    }
    pub fn finish(&mut self, end_ns: u64) {
        self.end_ns = Some(end_ns);
    }
}

/// Start a new root span.
pub fn start_root(
    name: &str,
    trace_id: TraceId,
    span_id: SpanId,
    start_ns: u64,
    kind: SpanKind,
) -> Span {
    Span {
        trace_id,
        span_id,
        parent_span_id: None,
        name: name.to_string(),
        kind,
        start_ns,
        end_ns: None,
        attributes: BTreeMap::new(),
        status_code: 0,
        status_message: None,
    }
}

/// Start a child span under a parent.
pub fn start_child(
    parent: &Span,
    name: &str,
    span_id: SpanId,
    start_ns: u64,
    kind: SpanKind,
) -> Span {
    Span {
        trace_id: parent.trace_id.clone(),
        span_id,
        parent_span_id: Some(parent.span_id.clone()),
        name: name.to_string(),
        kind,
        start_ns,
        end_ns: None,
        attributes: BTreeMap::new(),
        status_code: 0,
        status_message: None,
    }
}

/// Sampling decision: parent-based + ratio.
pub fn should_sample(parent_sampled: Option<bool>, ratio: f64, trace_id: &TraceId) -> bool {
    if let Some(p) = parent_sampled {
        return p; // respect parent's decision
    }
    // Deterministic sampling from trace-id first byte
    let bucket = (trace_id.0[0] as f64) / 256.0;
    bucket < ratio
}

/// OTLP-ish JSON export of a span.
pub fn to_otlp_json(s: &Span) -> String {
    let tid: String = s.trace_id.0.iter().map(|b| format!("{b:02x}")).collect();
    let sid: String = s.span_id.0.iter().map(|b| format!("{b:02x}")).collect();
    let pid = s
        .parent_span_id
        .as_ref()
        .map(|p| p.0.iter().map(|b| format!("{b:02x}")).collect::<String>());
    let mut out = format!(
        "{{\"traceId\":\"{tid}\",\"spanId\":\"{sid}\",\"name\":\"{}\",\"kind\":\"{:?}\",\"startTimeUnixNano\":\"{}\"",
        s.name, s.kind, s.start_ns
    );
    if let Some(p) = pid {
        out.push_str(&format!(",\"parentSpanId\":\"{p}\""));
    }
    if let Some(e) = s.end_ns {
        out.push_str(&format!(",\"endTimeUnixNano\":\"{e}\""));
    }
    if !s.attributes.is_empty() {
        out.push_str(",\"attributes\":{");
        for (i, (k, v)) in s.attributes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!("\"{k}\":\"{v}\""));
        }
        out.push('}');
    }
    if s.status_code != 0 {
        out.push_str(&format!(
            ",\"status\":{{\"code\":{}}}",
            if s.is_error() { 2 } else { 1 }
        ));
    }
    out.push('}');
    out
}

/// Validate a trace context header value.
pub fn validate_traceparent(s: &str) -> Result<TraceContext, &'static str> {
    parse_traceparent(s).ok_or("malformed traceparent")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_traceparent() {
        let tp = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let ctx = parse_traceparent(tp).unwrap();
        assert!(ctx.sampled());
        assert_eq!(ctx.to_traceparent(), tp);
    }

    #[test]
    fn reject_invalid() {
        assert!(
            parse_traceparent("00-00000000000000000000000000000000-00f067aa0ba902b7-01").is_none()
        );
        assert!(parse_traceparent("bad").is_none());
        assert!(parse_traceparent("00-xyz-00f067aa0ba902b7-01").is_none());
    }

    #[test]
    fn child_span_links() {
        let (tid, sid) = ids_from_seed(b"test");
        let root = start_root("op", tid, sid, 100, SpanKind::Server);
        let (tid2, sid2) = ids_from_seed(b"child");
        let _ = tid2;
        let child = start_child(&root, "db", SpanId(sid2.0), 150, SpanKind::Client);
        assert_eq!(child.trace_id, root.trace_id);
        assert_eq!(child.parent_span_id, Some(root.span_id.clone()));
    }

    #[test]
    fn sampling_ratio() {
        let (tid, _) = ids_from_seed(b"sample-test");
        assert!(should_sample(None, 1.0, &tid));
        assert!(!should_sample(None, 0.0, &tid));
        assert!(!should_sample(Some(false), 1.0, &tid)); // parent wins
    }
}
