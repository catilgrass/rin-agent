# rin

## Introduction

The Rin executable: parses the command line and starts the backend and the selected frontend.

## Boundary

Does not draw the interface, serve connections or define the shared document model. `rin-frontend-gui` and `rin-frontend-tui` own the interfaces, `rin-backend` owns the service and `rin-core` owns the shared types.
