#![no_main]
//! The request-head parser behind `vaultline serve` (ADR-014): any bytes
//! must give a head within the limits or a refusal, never a panic.

use libfuzzer_sys::fuzz_target;
use vaultline_core::http::{BODY_LIMIT, head_end, parse_head};

fuzz_target!(|data: &[u8]| {
    if let Ok(head) = parse_head(data) {
        assert!(head.content_length <= BODY_LIMIT);
        assert!(head.path.starts_with('/'));
    }
    if let Some(end) = head_end(data) {
        let _ = parse_head(&data[..end]);
    }
});
