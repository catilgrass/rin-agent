# Rin Agent - 琳 - [Windows](https://github.com/catilgrass/rin-agent/releases/download/v0.1.1/rin.exe) or [Linux](https://github.com/catilgrass/rin-agent/releases/download/v0.1.1/rin)

A simple, boring AI Agent — in a single file.

The whole thing is a single binary — double-click and it runs. That's the kind of no-nonsense thing I like.

An entire session is just a `*.md` file — straightforward, edit it however you want.

btw: The name comes from me just mashing the keyboard — it might be taken already, but it sure is comfy to type.

## Features

Aside from `MCP`, `Rin` has no way to extend itself

It only gives you read/write/exec, compaction, and asking questions — nothing else, because I don't need anything else.

Five permission levels: `Chat`, `ReadOnly`, `Ask All`, `Ask Terminal`, `Allow`. No sandbox, I couldn't be bothered.

Also:

- Forking, rolling back, trimming the SKILL index, and editing the system prompt are all side effects of "the session is just Markdown".
- Dedicated "Pause" and "Resume" buttons — because typing "please continue" like a peasant every time a task hits a hiccup is beneath us :)

There's one rather special feature — use `;;` instead of a queue, like this:

```input
Implement the feature: ask for confirmation before closing when dirty, and ask whether to save. ;; test autonomously and commit ;;
```

When one round of the task finishes, the next one is sent automatically — using `;;` is handier than CRUD-ing a task table.

<p align="center">
  <img src="res/screenshot.png" alt="Rin screenshot" width="80%" />
</p>

## License

MIT
