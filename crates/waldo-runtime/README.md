# waldo-runtime

What [Waldo](https://justusewaldo.com) adds around his tools. Most people want the [`waldo-mcp`](https://crates.io/crates/waldo-mcp) crate, which holds the command line and the MCP server.

The tools and the hard stops live in `waldo-core`. This crate holds the rest: Waldo on screen, pause, play, and steer, the connectors that start each AI, the direct API runner, traces, history, and jobs. It also holds the Linux backend and the Android bridge, which are experimental.

- Source: https://github.com/justusewaldo/waldo
- Apache-2.0. Copyright 2026 Veso AI.
