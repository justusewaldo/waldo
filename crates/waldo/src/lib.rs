//! Waldo: hands for every AI on your Mac. This package holds the command
//! line and the MCP server.
//!
//! - `waldo`: the command line. `waldo mcp` runs the MCP server.
//! - `waldo-mcp`: the MCP server alone, under the name MCP registries and
//!   clients use for this package.
//!
//! The tools live in the `waldo-core` crate. The overlay, the connectors, and
//! the records live in `waldo-runtime`.

#[cfg(target_os = "macos")]
pub mod body;
pub mod mcp;
pub mod pipe;
pub mod schema;

/// Exit quietly when the reader of our output goes away, as when the output
/// is piped to `head`. 13 is SIGPIPE and 0 is the default action.
pub fn quiet_sigpipe() {
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    unsafe { signal(13, 0) };
}

/// The other way round, for the server: a write to a helper that has died is
/// an error to answer, not the end of the server. 1 is ignore.
pub fn outlive_helpers() {
    extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    unsafe { signal(13, 1) };
}
