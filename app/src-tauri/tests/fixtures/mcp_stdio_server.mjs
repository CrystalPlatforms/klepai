// A scripted MCP server speaking newline-delimited JSON-RPC 2.0 over stdio —
// the fixture the manager's stdio transport tests spawn (no dependencies, no
// network; node runs it straight from the repo tree).
//
// Modes (argv[2]):
//   (absent)  full server: initialize / initialized / tools/list with one
//             cursor page (proves the client walks nextCursor) / tools/call
//   "silent"  answers the handshake so connect succeeds, then never answers
//             a tools/call — drives the 30 s call-timeout path.
//
// Env knobs:
//   MCP_FIXTURE_PREFIX  prepended to every tool name, so two fixtures can
//                       serve distinct tool sets (the no-alias tests).
//   MCP_FIXTURE_TOKEN   echoed by echo_env — proves parsed env lines reach
//                       the spawned process.

import readline from "node:readline";

const prefix = process.env.MCP_FIXTURE_PREFIX ?? "";
const mode = process.argv[2] ?? "";

const tools = [
  {
    name: `${prefix}ping`,
    description: "Answers with pong",
    inputSchema: { type: "object", properties: {}, required: [] },
  },
  {
    name: `${prefix}echo_env`,
    description: "Echoes one environment variable",
    inputSchema: {
      type: "object",
      properties: { name: { type: "string" } },
      required: ["name"],
    },
  },
];

const send = (message) => process.stdout.write(JSON.stringify(message) + "\n");

const answer = (message) => {
  if (message.method === "initialize") {
    send({
      jsonrpc: "2.0",
      id: message.id,
      result: {
        protocolVersion: "2025-06-18",
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: "klepai-fixture", version: "0.0.1" },
      },
    });
    return;
  }
  if (message.method === "notifications/initialized") {
    return; // a notification: never answered
  }
  if (message.method === "tools/list") {
    if (mode === "silent") {
      send({ jsonrpc: "2.0", id: message.id, result: { tools } });
      return;
    }
    // Page 1 carries ping plus a cursor; page 2 (cursor present) echo_env.
    if (!message.params?.cursor) {
      send({
        jsonrpc: "2.0",
        id: message.id,
        result: { tools: [tools[0]], nextCursor: "page-2" },
      });
    } else {
      send({ jsonrpc: "2.0", id: message.id, result: { tools: [tools[1]] } });
    }
    return;
  }
  if (message.method === "tools/call") {
    // Silent mode exists to drive the 30 s call timeout: the handshake is
    // answered, every call falls through unanswered.
    if (mode === "silent") return;
    const name = message.params?.name ?? "";
    if (name === `${prefix}ping`) {
      send({
        jsonrpc: "2.0",
        id: message.id,
        result: { content: [{ type: "text", text: "pong" }] },
      });
    } else if (name === `${prefix}echo_env`) {
      const value = process.env[message.params.arguments?.name] ?? "<unset>";
      send({
        jsonrpc: "2.0",
        id: message.id,
        result: { content: [{ type: "text", text: value }] },
      });
    } else {
      send({
        jsonrpc: "2.0",
        id: message.id,
        result: {
          content: [{ type: "text", text: `no such tool ${name}` }],
          isError: true,
        },
      });
    }
    return;
  }
  // Anything else (including a second tools/call in silent mode) falls
  // through unanswered.
};

const lines = readline.createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let message;
  try {
    message = JSON.parse(trimmed);
  } catch {
    return; // noise lines are dropped, exactly what the client tolerates
  }
  answer(message);
});
