//! Wire protocol, DTOs, JSON-RPC 2.0 framing, and OpenRPC schema for `wells`.
//!
//! Full implementation is tracked in `features/F01-protocol-and-schema.md`.

/// Protocol version announced by `wells-core` and checked by `wells-cli`.
pub const PROTOCOL_VERSION: &str = "0.1.0";
