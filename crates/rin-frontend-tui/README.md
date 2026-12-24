# rin-frontend-tui

## Introduction

The terminal frontend for Rin: the live context document in the terminal.

## Boundary

Does not read or write stored session, model, MCP, pinned-directory, attachment or UI-state files, serve connections or call model providers. `rin-backend` owns storage and service behavior, and `rin-core` owns the shared types, pure rules and wire protocol.
