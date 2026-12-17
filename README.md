# Streamu

Multi-instance native application and PC game streaming host daemon for **JellyEmu**.

## Features (Architecture)
- **Outbound Control Plane:** Connects over WebSocket to JellyEmu (`/jellyemu/stream/ws`) using a pairing token — no inbound ports required on worker nodes.
- **Multi-Instance Isolation:** Each launched app gets an isolated `StreamInstance` with process-tree tracking (Windows Job Objects / Linux process groups), isolated audio capture (Windows Process Loopback / Linux PipeWire null sinks), and scoped raw input injection.
- **WebRTC Media & Raw Input:** Streams H.264/VP8 video and Opus audio alongside an unordered/unreliable WebRTC `DataChannel` for raw mouse deltas (`EV_REL` / `MOUSEEVENTF_MOVE`), hardware scan-code keyboard events, and virtual gamepads (`ViGEmBus` / `/dev/uinput`).

## Quick Start
```bash
cp streamu.example.toml streamu.toml
cargo run -- run --config streamu.toml
```
