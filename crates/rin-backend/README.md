# rin-backend

## Introduction

The Rin backend service: accepts frontend connections over the loopback protocol and serves model conversations with streamed tool calls, blocking confirmations and questions, background project indexing and MCP tool calls.

## Boundary

Does not draw interfaces or define the session document and wire format. `rin-frontend-gui` and `rin-frontend-tui` own the interfaces and `rin-core` owns the shared types.
