# rin-frontend-tui

## Introduction

The terminal frontend for Rin: the live context document, input queue, model settings, sessions, MCP servers, usage, project indexes and directory picker in the terminal.

## Boundary

Accesses backend state only through the loopback protocol. Does not read or write the stored session, model, MCP, pinned-directory, attachment or UI-state files owned by `rin-backend`, serve connections or call model providers; `rin-backend` owns storage and service behavior, and `rin-core` owns the shared types, pure rules and wire protocol. The frontend reads the handshake token file to authenticate the connection and writes fetched remote attachment previews into the local preview cache under the config directory.
