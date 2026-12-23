#!/usr/bin/env node
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SERVER_NAME = "rin-deepseek-fetch";
const SERVER_VERSION = "0.2.0";
const LOOPBACK_HOST = "127.0.0.1";
const DEFAULT_PORT = 39271;
const DEFAULT_COUNT = 4;
const FALLBACK_PROTOCOL_VERSION = "2025-03-26";
const SUPPORTED_PROTOCOL_VERSIONS = new Set([
  "2024-11-05",
  "2025-03-26",
  "2025-06-18",
]);
const UPSTREAM_TIMEOUT_MS = 60_000;
const MAX_REQUEST_BYTES = 1024 * 1024;
const MAX_OUTPUT_CHARS = 15_000;
const SEARCH_SNIPPET_CAPS = [240, 180, 120, 80, 40, 0];
const SEARCH_SUMMARY_CAPS = [
  2000, 1400, 1000, 700, 500, 350, 220, 140, 80, 40, 0,
];
const SEARCH_CONTENT_CAPS = [4000, 2500, 1500, 900, 500, 250, 100, 0];

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const PID_FILE = path.join(SCRIPT_DIR, "server.pid");

class ProtocolError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "ProtocolError";
    this.code = code;
  }
}

class HttpError extends Error {
  constructor(status, message) {
    super(message);
    this.name = "HttpError";
    this.status = status;
  }
}

const TOOL_DEFINITIONS = [
  {
    name: "search",
    description:
      "Search the web with the DeepSeek Search API. Returns titles, URLs, snippets, summaries, sources, dates, authority and rerank scores. Keep count small and refine the query instead of raising count; Summary is usually more informative than Snippet. Scores compare only within one query, and Authority is an upstream signal rather than a quality guarantee. Snippets and summaries may come from secondhand sources, so verify important claims against primary sources. The query supports site:, -site:, -term, quoted phrases, lang:, after: and before:; site: is not a strict filter, so include project names or exact identifiers to narrow results.",
    annotations: { readOnlyHint: true, openWorldHint: true },
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        query: {
          type: "string",
          minLength: 1,
          maxLength: 10000,
          description:
            "Search query, 1 to 10000 Unicode characters and not all whitespace. Supports search operators.",
        },
        count: {
          type: "integer",
          minimum: 1,
          maximum: 50,
          default: DEFAULT_COUNT,
          description:
            "Number of results to return, 1 to 50. Defaults to 4 to keep output readable. Refine the query instead of raising count.",
        },
        ori_question: {
          type: "string",
          minLength: 1,
          maxLength: 10000,
          description:
            "Original user question that triggered the search, 1 to 10000 characters. Helps the search engine understand intent.",
        },
        localization: {
          type: "string",
          description: "IP address used to prefer localized search results.",
        },
        need_content: {
          type: "boolean",
          default: false,
          description:
            "Return page body text in each result content field. Defaults to false. Enabling it increases output size and content may be shortened to fit the output limit.",
        },
      },
      required: ["query"],
    },
  },
  {
    name: "fetch",
    description:
      "Fetch one web page with the DeepSeek Fetch API and return its title and Markdown content. Fetch can fail when DeepSeek cannot obtain usable content, so treat a failure as unavailable through this API rather than proof that the page does not exist. Prefer search summaries when full page text is not required.",
    annotations: { readOnlyHint: true, openWorldHint: true },
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        url: {
          type: "string",
          minLength: 1,
          maxLength: 8192,
          description:
            "HTTP or HTTPS URL with a host and without a username or password, at most 8192 characters.",
        },
      },
      required: ["url"],
    },
  },
];

const STATUS_HINTS = new Map([
  [400, "The request headers or body are invalid"],
  [401, "The DeepSeek API key is missing or invalid"],
  [402, "The DeepSeek account balance is insufficient"],
  [
    403,
    "DeepSeek rejected the fetch request under its security policy; try opening the URL directly",
  ],
  [
    404,
    "DeepSeek could not obtain usable page content, which does not prove the page does not exist; the page may be unavailable, blocked by the site, an unsupported content type, or have no extractable Markdown",
  ],
  [408, "DeepSeek timed out reading the request body; retry later"],
  [413, "The request body exceeds the size limit"],
  [429, "The DeepSeek rate limit was exceeded; retry later"],
  [500, "DeepSeek internal server error; retry later"],
  [504, "DeepSeek downstream request timed out; retry later"],
]);

function isPlainObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function unicodeLength(value) {
  return [...value].length;
}

function oneLine(value, fallback) {
  if (typeof value !== "string") return fallback;
  const flat = value.replace(/\s+/g, " ").trim();
  return flat === "" ? fallback : flat;
}

function truncateOutput(text, label = "Output") {
  if (text.length <= MAX_OUTPUT_CHARS) return text;
  const marker = `\n[${label} truncated at ${MAX_OUTPUT_CHARS} characters]`;
  return `${text.slice(0, MAX_OUTPUT_CHARS - marker.length)}${marker}`;
}

function clipInline(value, limit) {
  if (limit <= 0 || value === "") return "";
  if (value.length <= limit) return value;
  if (limit <= 3) return value.slice(0, limit);
  return `${value.slice(0, limit - 3).trimEnd()}...`;
}

function clipBlock(value, limit) {
  if (limit <= 0 || value === "") return "";
  if (value.length <= limit) return value;
  const marker = "\n[content truncated]";
  if (limit <= marker.length) return value.slice(0, limit);
  return `${value.slice(0, limit - marker.length).trimEnd()}${marker}`;
}

function toolText(text) {
  return { content: [{ type: "text", text }], isError: false };
}

function toolError(text) {
  return { content: [{ type: "text", text }], isError: true };
}

function resolvePort() {
  const raw = process.env.RIN_DEEPSEEK_MCP_PORT;
  if (raw === undefined || raw === "") return DEFAULT_PORT;
  if (!/^\d+$/.test(raw)) {
    throw new Error(
      "RIN_DEEPSEEK_MCP_PORT must be an integer between 1 and 65535.",
    );
  }
  const port = Number(raw);
  if (port < 1 || port > 65535) {
    throw new Error(
      "RIN_DEEPSEEK_MCP_PORT must be an integer between 1 and 65535.",
    );
  }
  return port;
}

function resolveBaseUrl() {
  const raw = (
    process.env.DEEPSEEK_API_BASE_URL || "https://api.deepseek.com"
  ).trim();
  let parsed;
  try {
    parsed = new URL(raw);
  } catch {
    throw new Error("DEEPSEEK_API_BASE_URL must be an http or https URL.");
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("DEEPSEEK_API_BASE_URL must be an http or https URL.");
  }
  return raw.replace(/\/+$/, "");
}

function buildSearchPayload(args) {
  if (!isPlainObject(args)) {
    return { error: "Arguments must be a JSON object." };
  }
  for (const key of Object.keys(args)) {
    if (
      ![
        "query",
        "count",
        "ori_question",
        "localization",
        "need_content",
      ].includes(key)
    ) {
      return { error: `Unknown argument \`${key}\` for tool \`search\`.` };
    }
  }
  if (typeof args.query !== "string") {
    return { error: "`query` must be a string." };
  }
  if (args.query.trim() === "") {
    return { error: "`query` must not be empty or whitespace only." };
  }
  if (unicodeLength(args.query) > 10000) {
    return { error: "`query` must be at most 10000 Unicode characters." };
  }
  const payload = { query: args.query, count: DEFAULT_COUNT };
  if (args.count !== undefined) {
    if (!Number.isInteger(args.count) || args.count < 1 || args.count > 50) {
      return { error: "`count` must be an integer between 1 and 50." };
    }
    payload.count = args.count;
  }
  if (args.ori_question !== undefined && args.ori_question !== null) {
    if (typeof args.ori_question !== "string") {
      return { error: "`ori_question` must be a string or null." };
    }
    const length = unicodeLength(args.ori_question);
    if (length < 1 || length > 10000) {
      return { error: "`ori_question` must be 1 to 10000 Unicode characters." };
    }
    payload.ori_question = args.ori_question;
  }
  if (args.localization !== undefined && args.localization !== null) {
    if (typeof args.localization !== "string") {
      return { error: "`localization` must be a string or null." };
    }
    payload.localization = args.localization;
  }
  if (args.need_content !== undefined) {
    if (typeof args.need_content !== "boolean") {
      return { error: "`need_content` must be a boolean." };
    }
    payload.need_content = args.need_content;
  }
  return { payload };
}

function buildFetchPayload(args) {
  if (!isPlainObject(args)) {
    return { error: "Arguments must be a JSON object." };
  }
  for (const key of Object.keys(args)) {
    if (key !== "url") {
      return { error: `Unknown argument \`${key}\` for tool \`fetch\`.` };
    }
  }
  if (typeof args.url !== "string") {
    return { error: "`url` must be a string." };
  }
  const url = args.url.trim();
  if (url === "") {
    return { error: "`url` must not be empty." };
  }
  if (unicodeLength(url) > 8192) {
    return { error: "`url` must be at most 8192 Unicode characters." };
  }
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    return { error: "`url` must be a valid HTTP or HTTPS URL." };
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return { error: "`url` must use http or https." };
  }
  if (parsed.hostname === "") {
    return { error: "`url` must include a host." };
  }
  if (parsed.username !== "" || parsed.password !== "") {
    return { error: "`url` must not include a username or password." };
  }
  return { payload: { url } };
}

function formatErrorDetail(detail, status) {
  const endsWithPunctuation = /[.!?]$/.test(detail);
  const hint = STATUS_HINTS.get(status);
  const hintText = hint ? ` ${hint}.` : "";
  return `DeepSeek API returned HTTP ${status}: ${detail}${endsWithPunctuation ? "" : "."}${hintText}`;
}

async function callDeepSeek(endpoint, payload) {
  const apiKey = (process.env.DEEPSEEK_API_KEY || "").trim();
  if (apiKey === "") {
    return {
      ok: false,
      error:
        "DEEPSEEK_API_KEY is not set for the MCP server process, so the DeepSeek API cannot be called.",
    };
  }
  const url = `${DEEPSEEK_BASE_URL}${endpoint}`;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), UPSTREAM_TIMEOUT_MS);
  try {
    const response = await fetch(url, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${apiKey}`,
        "Content-Type": "application/json",
        Accept: "application/json",
      },
      body: JSON.stringify(payload),
      signal: controller.signal,
    });
    const text = await response.text();
    let data = null;
    let parsed = true;
    if (text.trim() !== "") {
      try {
        data = JSON.parse(text);
      } catch {
        parsed = false;
      }
    }
    if (!response.ok) {
      const detail =
        isPlainObject(data?.error) &&
        typeof data.error.message === "string" &&
        data.error.message.trim() !== ""
          ? data.error.message.trim()
          : text.trim().slice(0, 500) ||
            response.statusText ||
            "no error detail";
      return { ok: false, error: formatErrorDetail(detail, response.status) };
    }
    if (!parsed || !isPlainObject(data)) {
      return {
        ok: false,
        error:
          "DeepSeek API returned a response that is not a valid JSON object.",
      };
    }
    return { ok: true, data };
  } catch (error) {
    if (error?.name === "AbortError") {
      return {
        ok: false,
        error: `DeepSeek API request timed out after ${UPSTREAM_TIMEOUT_MS / 1000} seconds.`,
      };
    }
    const cause =
      error?.cause?.code ||
      error?.cause?.message ||
      error?.message ||
      String(error);
    return { ok: false, error: `DeepSeek API request failed: ${cause}.` };
  } finally {
    clearTimeout(timer);
  }
}

function normalizeSearchItem(item) {
  const meta = [];
  const siteName = oneLine(item.site_name, "");
  if (siteName !== "") meta.push(`Source: ${siteName}`);
  if (typeof item.date === "string" && item.date.trim() !== "") {
    meta.push(`Date: ${item.date.trim()}`);
  }
  if (Number.isFinite(item.authority))
    meta.push(`Authority: ${item.authority}`);
  if (Number.isFinite(item.rerank_score))
    meta.push(`Score: ${item.rerank_score}`);
  return {
    title: oneLine(item.title, "(untitled)"),
    url: oneLine(item.url, "(missing)"),
    meta: meta.join(" | "),
    snippet: oneLine(item.snippet, ""),
    summary: oneLine(item.summary, ""),
    content: typeof item.content === "string" ? item.content.trim() : "",
  };
}

function buildSearchOutput(
  query,
  shownItems,
  total,
  snippetCap,
  summaryCap,
  contentCap,
) {
  const lines = [`DeepSeek search: ${query}`];
  if (shownItems.length < total) {
    lines.push(`Results: ${total} (showing first ${shownItems.length})`);
  } else {
    lines.push(`Results: ${total}`);
  }
  let shortened = shownItems.length < total;
  shownItems.forEach((item, index) => {
    lines.push("");
    lines.push(`${index + 1}. ${item.title}`);
    lines.push(`URL: ${item.url}`);
    if (item.meta !== "") lines.push(item.meta);
    if (item.snippet !== "") {
      if (snippetCap > 0) {
        const snippet = clipInline(item.snippet, snippetCap);
        if (snippet.length < item.snippet.length) shortened = true;
        lines.push(`Snippet: ${snippet}`);
      } else {
        shortened = true;
      }
    }
    if (item.summary !== "") {
      if (summaryCap > 0) {
        const summary = clipInline(item.summary, summaryCap);
        if (summary.length < item.summary.length) shortened = true;
        lines.push(`Summary: ${summary}`);
      } else {
        shortened = true;
      }
    }
    if (item.content !== "") {
      if (contentCap > 0) {
        const content = clipBlock(item.content, contentCap);
        if (content.length < item.content.length) shortened = true;
        lines.push("Content:");
        lines.push(content);
      } else {
        shortened = true;
      }
    }
  });
  lines.push("");
  lines.push(
    "Note: scores are comparable only within this query; rankings and summaries are search-derived and need verification.",
  );
  if (shortened) {
    lines.push(
      "Note: some fields or results were shortened to fit the output limit.",
    );
  }
  return lines.join("\n");
}

function formatSearchResults(query, results) {
  const items = results.filter(isPlainObject).map(normalizeSearchItem);
  if (items.length === 0) {
    return `DeepSeek search: ${query}\nResults: 0\nNo matching results.`;
  }
  const contentCaps = items.some((item) => item.content !== "")
    ? SEARCH_CONTENT_CAPS
    : [0];
  for (const summaryCap of SEARCH_SUMMARY_CAPS) {
    for (const contentCap of contentCaps) {
      for (const snippetCap of SEARCH_SNIPPET_CAPS) {
        const output = buildSearchOutput(
          query,
          items,
          items.length,
          snippetCap,
          summaryCap,
          contentCap,
        );
        if (output.length <= MAX_OUTPUT_CHARS) return output;
      }
    }
  }
  for (let shown = items.length - 1; shown >= 1; shown -= 1) {
    const output = buildSearchOutput(
      query,
      items.slice(0, shown),
      items.length,
      0,
      0,
      0,
    );
    if (output.length <= MAX_OUTPUT_CHARS) return output;
  }
  return truncateOutput(
    buildSearchOutput(query, items.slice(0, 1), items.length, 0, 0, 0),
    "Search output",
  );
}

async function handleSearch(args) {
  const built = buildSearchPayload(args);
  if (built.error) return toolError(built.error);
  const response = await callDeepSeek("/v1/tools/search", built.payload);
  if (!response.ok) return toolError(response.error);
  if (!Array.isArray(response.data.results)) {
    return toolError("DeepSeek search response has no results array.");
  }
  return toolText(
    formatSearchResults(built.payload.query, response.data.results),
  );
}

async function handleFetch(args) {
  const built = buildFetchPayload(args);
  if (built.error) return toolError(built.error);
  const response = await callDeepSeek("/v1/tools/fetch", built.payload);
  if (!response.ok) return toolError(response.error);
  if (typeof response.data.content !== "string") {
    return toolError("DeepSeek fetch response has no content string.");
  }
  const lines = [`URL: ${built.payload.url}`];
  const title = oneLine(response.data.title, "");
  if (title !== "") lines.push(`Title: ${title}`);
  lines.push("");
  lines.push(response.data.content);
  return toolText(truncateOutput(lines.join("\n"), "Page content"));
}

async function handleRpc(message) {
  if (
    !isPlainObject(message) ||
    message.jsonrpc !== "2.0" ||
    typeof message.method !== "string" ||
    message.method === ""
  ) {
    throw new ProtocolError(-32600, "Invalid JSON-RPC request.");
  }
  const params = isPlainObject(message.params) ? message.params : {};
  switch (message.method) {
    case "initialize": {
      const requested =
        typeof params.protocolVersion === "string"
          ? params.protocolVersion
          : "";
      return {
        protocolVersion: SUPPORTED_PROTOCOL_VERSIONS.has(requested)
          ? requested
          : FALLBACK_PROTOCOL_VERSION,
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: SERVER_NAME, version: SERVER_VERSION },
      };
    }
    case "ping":
      return {};
    case "tools/list":
      return { tools: TOOL_DEFINITIONS };
    case "tools/call": {
      if (typeof params.name !== "string" || params.name.trim() === "") {
        throw new ProtocolError(-32602, "`tools/call` requires a tool name.");
      }
      const args = params.arguments === undefined ? {} : params.arguments;
      if (!isPlainObject(args)) {
        return toolError("Tool arguments must be a JSON object.");
      }
      if (params.name === "search") return handleSearch(args);
      if (params.name === "fetch") return handleFetch(args);
      throw new ProtocolError(-32602, `Unknown tool: ${params.name}`);
    }
    default:
      throw new ProtocolError(-32601, `Method not found: ${message.method}`);
  }
}

function rpcErrorBody(id, code, message) {
  return { jsonrpc: "2.0", id, error: { code, message } };
}

async function processMessage(message) {
  if (!isPlainObject(message)) {
    return rpcErrorBody(null, -32600, "Invalid JSON-RPC message.");
  }
  if (!Object.prototype.hasOwnProperty.call(message, "id")) {
    // Notifications such as notifications/initialized have no response.
    return null;
  }
  const id = message.id;
  try {
    const result = await handleRpc(message);
    return { jsonrpc: "2.0", id, result };
  } catch (error) {
    if (error instanceof ProtocolError) {
      return rpcErrorBody(id, error.code, error.message);
    }
    console.error(`${SERVER_NAME}: ${error?.stack || error}`);
    return rpcErrorBody(
      id,
      -32603,
      "Internal error while handling the request.",
    );
  }
}

function readBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let size = 0;
    let settled = false;
    req.on("data", (chunk) => {
      if (settled) return;
      size += chunk.length;
      if (size > MAX_REQUEST_BYTES) {
        settled = true;
        reject(new HttpError(413, "Request body exceeds the size limit."));
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => {
      if (!settled) {
        settled = true;
        resolve(Buffer.concat(chunks).toString("utf8"));
      }
    });
    req.on("error", (error) => {
      if (!settled) {
        settled = true;
        reject(error);
      }
    });
  });
}

function sendJson(res, status, body) {
  const text = JSON.stringify(body);
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Content-Length": Buffer.byteLength(text),
    "Cache-Control": "no-store",
  });
  res.end(text);
}

function sendEmpty(res, status, headers = {}) {
  res.writeHead(status, { "Cache-Control": "no-store", ...headers });
  res.end();
}

const PORT = resolvePort();
const DEEPSEEK_BASE_URL = resolveBaseUrl();

const server = http.createServer(async (req, res) => {
  try {
    const requestUrl = new URL(req.url || "/", `http://${LOOPBACK_HOST}`);
    if (requestUrl.pathname === "/health") {
      if (req.method !== "GET") {
        sendEmpty(res, 405, { Allow: "GET" });
        return;
      }
      sendJson(res, 200, {
        status: "ok",
        name: SERVER_NAME,
        version: SERVER_VERSION,
      });
      return;
    }
    if (requestUrl.pathname !== "/mcp") {
      sendJson(res, 404, { error: "Not found" });
      return;
    }
    if (req.method !== "POST") {
      // This server is stateless and does not expose a GET event stream.
      sendEmpty(res, 405, { Allow: "POST" });
      return;
    }
    let raw;
    try {
      raw = await readBody(req);
    } catch (error) {
      const status = error instanceof HttpError ? error.status : 400;
      const message =
        error instanceof Error
          ? error.message
          : "Cannot read the request body.";
      sendJson(res, status, rpcErrorBody(null, -32700, message));
      return;
    }
    let message;
    try {
      message = JSON.parse(raw);
    } catch {
      sendJson(
        res,
        400,
        rpcErrorBody(
          null,
          -32700,
          "Parse error: request body is not valid JSON.",
        ),
      );
      return;
    }
    if (Array.isArray(message)) {
      const responses = [];
      for (const item of message) {
        const response = await processMessage(item);
        if (response !== null) responses.push(response);
      }
      if (responses.length === 0) {
        sendEmpty(res, 202);
        return;
      }
      sendJson(res, 200, responses);
      return;
    }
    const response = await processMessage(message);
    if (response === null) {
      sendEmpty(res, 202);
      return;
    }
    sendJson(res, 200, response);
  } catch (error) {
    console.error(`${SERVER_NAME}: ${error?.stack || error}`);
    if (!res.headersSent) {
      sendJson(res, 500, rpcErrorBody(null, -32603, "Internal server error."));
    }
  }
});

function cleanupPidFile() {
  try {
    const current = fs.readFileSync(PID_FILE, "utf8").trim();
    if (current === String(process.pid)) {
      fs.rmSync(PID_FILE, { force: true });
    }
  } catch {
    // The PID file is optional cleanup state and may already be gone.
  }
}

server.on("error", (error) => {
  if (error.code === "EADDRINUSE") {
    console.error(`${SERVER_NAME}: port ${PORT} is already in use.`);
  } else {
    console.error(`${SERVER_NAME}: server error: ${error.message}`);
  }
  process.exitCode = 1;
});

server.listen(PORT, LOOPBACK_HOST, () => {
  try {
    fs.writeFileSync(PID_FILE, `${process.pid}\n`, "utf8");
  } catch (error) {
    console.error(`${SERVER_NAME}: cannot write PID file: ${error.message}`);
  }
  console.error(
    `${SERVER_NAME}: listening on http://${LOOPBACK_HOST}:${PORT}/mcp`,
  );
});

for (const signal of ["SIGINT", "SIGTERM", "SIGHUP", "SIGBREAK"]) {
  process.on(signal, () => {
    server.close(() => {
      cleanupPidFile();
      process.exit(0);
    });
    setTimeout(() => {
      cleanupPidFile();
      process.exit(0);
    }, 500).unref();
  });
}

process.on("exit", cleanupPidFile);
