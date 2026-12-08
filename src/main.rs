#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-trace — trace context CLI.
//!
//! Usage:
//!   sigmaos-trace parse <traceparent>
//!   sigmaos-trace validate <traceparent>
//!   sigmaos-trace sample <trace-id-hex> <ratio>
//!   sigmaos-trace otlp <span-json-fields...>  # demo span export

use distributed_tracing as lib;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: sigmaos-trace <parse|validate|sample|span> ...");
        return ExitCode::from(2);
    }
    match args[1].as_str() {
        "parse" | "validate" => match lib::parse_traceparent(&args[2]) {
            Some(ctx) => {
                println!(
                    "trace-id: {}",
                    ctx.trace_id
                        .0
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
                println!(
                    "span-id:  {}",
                    ctx.span_id
                        .0
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
                println!(
                    "flags:    0x{:02x} sampled={}",
                    ctx.trace_flags,
                    ctx.sampled()
                );
                println!("traceparent: {}", ctx.to_traceparent());
                ExitCode::SUCCESS
            }
            None => {
                eprintln!("invalid traceparent");
                ExitCode::FAILURE
            }
        },
        "sample" => {
            if args.len() < 4 {
                return ExitCode::from(2);
            }
            let hex = args[2].trim();
            let bytes = (0..hex.len().min(32))
                .step_by(2)
                .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
                .collect::<Vec<u8>>();
            let mut tid = [0u8; 16];
            for (i, b) in bytes.iter().take(16).enumerate() {
                tid[i] = *b;
            }
            let ratio: f64 = args[3].parse().unwrap_or(0.0);
            let decision = lib::should_sample(None, ratio, &lib::TraceId(tid));
            println!("{}", if decision { "SAMPLE" } else { "DROP" });
            ExitCode::SUCCESS
        }
        "span" => {
            // sigmaos-trace span <name> <trace-id-hex> [parent-span-id-hex]
            if args.len() < 4 {
                return ExitCode::from(2);
            }
            let hex_to = |h: &str, n: usize| -> Vec<u8> {
                (0..h.len().min(n * 2))
                    .step_by(2)
                    .filter_map(|i| u8::from_str_radix(&h[i..(i + 2).min(h.len())], 16).ok())
                    .collect()
            };
            let tb = hex_to(&args[3], 16);
            let mut tid = [0u8; 16];
            for (i, b) in tb.iter().take(16).enumerate() {
                tid[i] = *b;
            }
            let (_, sid_seed) = lib::ids_from_seed(args[2].as_bytes());
            let parent = args.get(4).map(|h| {
                let pb = hex_to(h, 8);
                let mut sid = [0u8; 8];
                for (i, b) in pb.iter().take(8).enumerate() {
                    sid[i] = *b;
                }
                lib::SpanId(sid)
            });
            let mut span = lib::Span {
                trace_id: lib::TraceId(tid),
                span_id: sid_seed,
                parent_span_id: parent,
                name: args[2].clone(),
                kind: lib::SpanKind::Internal,
                start_ns: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos() as u64,
                end_ns: None,
                attributes: Default::default(),
                status_code: 0,
                status_message: None,
            };
            span.finish(span.start_ns + 1_000_000);
            println!("{}", lib::to_otlp_json(&span));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: sigmaos-trace <parse|validate|sample|span> ...");
            ExitCode::from(2)
        }
    }
}
