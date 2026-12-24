# rin-core

## Introduction

Shared domain and wire types for Rin: the Markdown session document format, session tree and attachment types, queue rules, request building, built-in model catalog, model and MCP configuration validation, tool and MCP binding rules, UI state defaults, directory layout, handshake token access and the loopback protocol.

## Boundary

Does not open windows, run a server, call model providers or read and write session, model, MCP, pinned-directory, attachment or UI-state files. `rin-backend` owns that storage and service behavior. `rin-frontend-gui` and `rin-frontend-tui` own the interfaces. Only the handshake token file is shared so local frontends can authenticate to the backend.
