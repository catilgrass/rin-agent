# rin-debugger

## Introduction

Development launcher for `rin`. It copies the built `rin` binary beside itself, starts that copy and restarts it when `target/debug/rin` changes. Before replacing the binary it asks the running app to quit through the debug reload trigger so the session and window state are saved. Writing the trigger file announced by the launcher also requests a graceful reload.

## Boundary

Does not build `rin`, draw the interface or run the backend. Cargo builds `rin`, and `rin` owns its own startup.
