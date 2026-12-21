# rin-frontend-gui

## Introduction

The GPUI frontend for Rin: the live context document window and its backend connection.

## Boundary

Does not serve connections or call model providers. `rin-backend` owns the service and `rin-core` owns the shared document model and wire types.
