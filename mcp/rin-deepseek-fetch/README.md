# rin-deepseek-fetch

## Introduction

A zero-dependency Node.js Streamable HTTP MCP server that exposes the DeepSeek Search and Fetch APIs as two tools:

- `search`: searches the web through `POST /v1/tools/search` and returns titles, URLs, snippets, summaries, sources, dates, authority, rerank scores and optional page content.
- `fetch`: fetches one web page through `POST /v1/tools/fetch` and returns its title and Markdown content.

## Boundary

It does not include an API key, a model provider or any stateful session storage. It requires network access to `https://api.deepseek.com` and a `DEEPSEEK_API_KEY` environment variable. It only listens on loopback and serves `POST /mcp`, plus `GET /health`.

## Output behavior

- `search` defaults to `count` 4. Explicit counts up to 50 are accepted.
- Search output stays under 15000 characters. Every returned result keeps its title, URL, metadata and snippet where possible; summaries and content are shortened first, and the header reports when results are omitted.
- Authority and Score are upstream ranking signals, not quality guarantees. Scores are comparable only within one query. Snippets and summaries are search-derived and need verification against primary sources.
- `fetch` failures are reported with the upstream HTTP status. A 403 or 404 means DeepSeek could not extract usable content, which does not prove the page does not exist.

## Environment

- `DEEPSEEK_API_KEY`: required at call time. Sent as `Authorization: Bearer <key>` to DeepSeek.
- `RIN_DEEPSEEK_MCP_PORT`: optional listen port, default `39271`.
- `DEEPSEEK_API_BASE_URL`: optional upstream base URL, default `https://api.deepseek.com`. Intended for proxies and tests.

## Run

```powershell
node server.mjs
```

The MCP endpoint is `http://127.0.0.1:39271/mcp`. The server writes its PID to `server.pid` and can be stopped with:

```powershell
node stop.mjs
```

## Rin MCP config

```json
{
  "name": "rin-deepseek-fetch",
  "url": "http://127.0.0.1:39271/mcp",
  "start": "node \"/path/to/mcp/server.mjs\"",
  "stop": "node \"/path/to/mcp/stop.mjs\"",
  "cwd": "/path/to/mcp/"
}
```
