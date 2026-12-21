# rin-frontend-tui

## Introduction

The terminal frontend for Rin: the live context document in the terminal.

## Boundary

Does not serve connections or call model providers. `rin-backend` owns the service and `rin-core` owns the shared document model and wire types.
