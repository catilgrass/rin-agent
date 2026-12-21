# rin-core

## Introduction

Shared domain model and wire types for Rin: the Markdown session document, the on-disk session tree with rename and delete, pinned directories, input queue rules, opening context loading from `AGENTS.md` and skill indexes, request building, config paths, handshake token storage and the loopback protocol.

## Boundary

Does not open windows, run a server, or call model providers. `rin-frontend-gui` and `rin-frontend-tui` own the interfaces and `rin-backend` owns the service and provider calls.
