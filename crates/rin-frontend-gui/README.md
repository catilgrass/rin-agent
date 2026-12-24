# rin-frontend-gui

## Introduction

The GPUI frontend for Rin: renders the live context document from backend snapshots and events, edits the queue and session view, and sends model, MCP, session and directory actions to the backend.

## Boundary

Does not read or write stored session, model, MCP, pinned-directory, attachment or UI-state files, serve connections or call model providers. `rin-backend` owns storage and service behavior, and `rin-core` owns the shared types, pure rules and wire protocol. The handshake token file is read only to authenticate the backend connection.
