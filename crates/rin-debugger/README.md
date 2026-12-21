# rin-debugger

## Introduction

Development launcher for `rin`. It copies the built `rin` binary beside itself, starts that copy and restarts it when `target/debug/rin` changes.

## Boundary

Does not build `rin`, draw the interface or run the backend. Cargo builds `rin`, and `rin` owns its own startup.
