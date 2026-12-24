# rin-backend

## Introduction

The Rin backend service: owns session, model, MCP, pinned-directory, attachment and UI-state storage; accepts frontend connections over the loopback protocol; and serves model conversations with streamed tool calls, blocking confirmations and questions, background project indexing and MCP tool calls.

## Boundary

Does not draw interfaces or define the shared document model, pure rules or wire format. `rin-frontend-gui` and `rin-frontend-tui` own the interfaces, and `rin-core` owns the shared types, rules, model catalog and protocol.
