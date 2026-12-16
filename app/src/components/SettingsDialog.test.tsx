//! Settings → MCPs (v0.1.4, issue #81) and the tab's red dot.
//!
//! Assumptions these tests encode:
//! - Every add passes the non-dismissible warning dialog first: Escape
//!   cannot close it (the UnrestrictedDialog gate pattern), the wording
//!   differs by server type (local: code on your machine; remote: data to
//!   an external server), Cancel aborts the add entirely (no invoke, no
//!   row) and Confirm creates the row.
//! - A refused save (duplicate name) lands back in the form with the
//!   store's validation error shown and the typed input intact.
//! - Rows render their status straight from the snapshot
//!   ("Connected · N tools", "Error · <message>") and offer Retry only when
//!   in error; the enable toggle and the delete confirm drive the backend
//!   commands.
//! - The MCPs tab label lights its red dot exactly when `hasMcpError` is
//!   true — the same rule the Sidebar's Settings icon uses.
//! - Other tabs stay untouched: their suites cover them; the invoke mock
//!   here answers their mounts with empty defaults.

import { beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";
import type { McpServer, McpStatusSnapshot } from "@/types";
import { SettingsDialog } from "./SettingsDialog";

let mcpRows: McpServer[];
let snapshot: McpStatusSnapshot | null;

const mcpServer = (overrides: Partial<McpServer>): McpServer => ({
  id: 1,
  name: "github",
  kind: "remote",
  command: null,
  env_vars: null,
  url: "https://mcp.github.com/mcp",
  api_key: null,
  oauth_access: null,
  oauth_refresh: null,
  oauth_expires_at: null,
  enabled: false,
  created_at: 0,
  ...overrides,
});

const errorSnapshot = (): McpStatusSnapshot => ({
  servers: [
    {
      server_id: 1,
      name: "github",
      enabled: true,
      state: "connected",
      tool_count: 5,
    },
    {
      server_id: 2,
      name: "neon",
      enabled: true,
      state: "error",
      tool_count: 0,
      error: "connect timed out after 10 s",
    },
  ],
  startup_connecting: false,
});

beforeEach(() => {
  cleanup();
  vi.mocked(invoke).mockReset();
  mcpRows = [];
  snapshot = null;
  // The default tab is Servers; the other tabs answer their mounts with
  // empty defaults so nothing here depends on them.
  vi.mocked(invoke).mockImplementation(async (command: string) => {
    switch (command) {
      case "list_servers":
        return [];
      case "list_mcp_servers":
        return mcpRows;
      case "list_skills":
      case "list_allowed_commands":
        return [];
      default:
        return [];
    }
  });
});

const renderSettings = () =>
  render(
    <SettingsDialog
      open
      onClose={() => {}}
      onServersChanged={() => {}}
      mcpSnapshot={snapshot}
    />,
  );

/** Opens the MCPs tab and waits for it to settle — with an optional row
 * name when the fixture ships rows (the empty state renders otherwise). */
const openMcps = async (rowName?: string) => {
  renderSettings();
  fireEvent.click(screen.getByRole("button", { name: "MCPs" }));
  await screen.findByRole("button", { name: "Add server" });
  if (rowName) {
    await screen.findByText(rowName);
  } else {
    await screen.findByText("No MCP servers yet. Add one to bring its tools to the model.");
  }
};

const fillLocalForm = () => {
  fireEvent.change(screen.getByPlaceholderText("github"), {
    target: { value: "files" },
  });
  fireEvent.change(screen.getByPlaceholderText("npx -y some-server"), {
    target: { value: "node fs.mjs" },
  });
};

const warningDialog = () =>
  within(
    screen
      .getByText("Add local MCP server?")
      .closest('[role="dialog"]') as HTMLElement,
  );

describe("the MCPs tab red dot mirrors the Settings icon", () => {
  it("lights exactly when an enabled server is in error", () => {
    snapshot = errorSnapshot();
    renderSettings();
    expect(screen.getByTitle("An MCP server failed to connect")).toBeInTheDocument();
  });

  it("stays off on a clean snapshot", () => {
    renderSettings();
    expect(screen.queryByTitle("An MCP server failed to connect")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "MCPs" })).toBeInTheDocument();
  });
});

describe("rows follow the live snapshot", () => {
  it("renders the per-server status text from the snapshot", async () => {
    snapshot = errorSnapshot();
    mcpRows = [
      mcpServer({
        id: 1,
        name: "github",
        kind: "local",
        command: "node github.mjs",
        url: null,
        enabled: true,
      }),
      mcpServer({ id: 2, name: "neon", enabled: true }),
    ];
    await openMcps("github");
    expect(screen.getByText("Connected · 5 tools")).toBeInTheDocument();
    // Sign in rides only remote rows (the OAuth flow itself is HITL — the
    // browser leg cannot run offline).
    expect(screen.getByTitle("Sign in (OAuth)")).toBeInTheDocument();
    expect(screen.getByLabelText("Sign in to neon")).toBeInTheDocument();
    expect(screen.queryByLabelText("Sign in to github")).not.toBeInTheDocument();
    expect(screen.getByText("Error · connect timed out after 10 s")).toBeInTheDocument();
    expect(screen.getByText("Error · connect timed out after 10 s")).toHaveClass("text-destructive");
    // Retry rides only the error row.
    expect(screen.getByTitle("Retry connection")).toBeInTheDocument();
  });

  it("the enable toggle drives set_mcp_server_enabled", async () => {
    mcpRows = [mcpServer({ id: 1, name: "github", enabled: false })];
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "set_mcp_server_enabled") {
        const requested = (args as { enabled?: boolean })?.enabled === true;
        return mcpServer({ id: 1, name: "github", enabled: requested });
      }
      if (command === "list_mcp_servers") return mcpRows;
      return [];
    });
    await openMcps("github");
    fireEvent.click(screen.getByRole("switch", { name: "Enable github" }));
    await screen.findByRole("switch", { name: "Disable github" });
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("set_mcp_server_enabled", {
      id: 1,
      enabled: true,
    });
  });

  it("delete confirms and removes the row", async () => {
    mcpRows = [mcpServer({ id: 1, name: "github" })];
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "delete_mcp_server") {
        const removed = (args as { id?: number })?.id;
        mcpRows = mcpRows.filter((row) => row.id !== removed);
        return null;
      }
      if (command === "list_mcp_servers") return mcpRows;
      return [];
    });
    await openMcps("github");
    fireEvent.click(screen.getByTitle("Delete"));
    expect(screen.getByText("Delete MCP server?")).toBeInTheDocument();
    fireEvent.click(within(
      screen.getByText("Delete MCP server?").closest('[role="dialog"]') as HTMLElement,
    ).getByRole("button", { name: "Delete" }));
    await screen.findByText("No MCP servers yet. Add one to bring its tools to the model.");
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("delete_mcp_server", { id: 1 });
  });

  it("a Retry action reconnects the errored server", async () => {
    snapshot = errorSnapshot();
    mcpRows = [mcpServer({ id: 2, name: "neon", enabled: true })];
    await openMcps("neon");
    fireEvent.click(screen.getByTitle("Retry connection"));
    await screen.findByText("Error · connect timed out after 10 s");
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("mcp_reconnect", { serverId: 2 });
  });
});

describe("the add flow passes the warning gate", () => {
  it("a local add warns with the machine wording, Cancel aborts entirely", async () => {
    await openMcps();
    fireEvent.click(screen.getByRole("button", { name: "Add server" }));
    fillLocalForm();
    fireEvent.click(screen.getByRole("button", { name: "Add" }));

    const warning = await screen.findByText("Add local MCP server?");
    expect(warning).toBeInTheDocument();
    expect(
      screen.getByText(/will run code on your machine/),
      "the local wording names what an add means",
    ).toBeInTheDocument();

    // Escape cannot dismiss the gate — the UnrestrictedDialog pattern.
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.getByText("Add local MCP server?")).toBeInTheDocument();

    fireEvent.click(warningDialog().getByRole("button", { name: "Cancel" }));
    expect(screen.queryByText("Add local MCP server?")).not.toBeInTheDocument();
    expect(vi.mocked(invoke)).not.toHaveBeenCalledWith(
      "add_mcp_server",
      expect.anything(),
    );
    // The form stays open with the input intact — the user can still
    // cancel the whole add or fix the values.
    expect(screen.getByDisplayValue("files")).toBeInTheDocument();
  });

  it("a confirmed local add creates the row through the backend", async () => {
    await openMcps();
    fireEvent.click(screen.getByRole("button", { name: "Add server" }));
    fillLocalForm();
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    await screen.findByText("Add local MCP server?");

    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "add_mcp_server") {
        mcpRows = [mcpServer({ id: 1, name: "files", kind: "local", command: "node fs.mjs" })];
        return mcpRows[0];
      }
      if (command === "list_mcp_servers") return mcpRows;
      return [];
    });

    fireEvent.click(warningDialog().getByRole("button", { name: "Add server" }));
    await screen.findByText("files");
    expect(screen.queryByText("Add local MCP server?")).not.toBeInTheDocument();
    expect(vi.mocked(invoke)).toHaveBeenCalledWith("add_mcp_server", {
      name: "files",
      kind: "local",
      command: "node fs.mjs",
      envVars: null,
      url: null,
      apiKey: null,
    });
  });

  it("a remote add warns with the external-server wording", async () => {
    await openMcps();
    fireEvent.click(screen.getByRole("button", { name: "Add server" }));
    fireEvent.change(screen.getByPlaceholderText("github"), {
      target: { value: "neon" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Remote" }));
    fireEvent.change(screen.getByPlaceholderText("https://example.com/mcp"), {
      target: { value: "https://mcp.neon.tech/mcp" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));

    await screen.findByText("Add remote MCP server?");
    expect(
      screen.getByText(/will go to an external server/),
      "the remote wording names where the data goes",
    ).toBeInTheDocument();
    expect(screen.queryByText("Add local MCP server?")).not.toBeInTheDocument();
  });

  it("a duplicate name surfaces the store's error inline with the input kept", async () => {
    await openMcps();
    fireEvent.click(screen.getByRole("button", { name: "Add server" }));
    fillLocalForm();
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    await screen.findByText("Add local MCP server?");

    vi.mocked(invoke).mockImplementation(async (command: string) => {
      if (command === "add_mcp_server") {
        throw new Error("an MCP server named “files” already exists");
      }
      if (command === "list_mcp_servers") return mcpRows;
      return [];
    });

    fireEvent.click(warningDialog().getByRole("button", { name: "Add server" }));
    await screen.findByText(/already exists/);
    expect(screen.getByDisplayValue("files")).toBeInTheDocument();
    expect(screen.getByDisplayValue("node fs.mjs")).toBeInTheDocument();
  });

  it("a form with no command refuses to even warn", async () => {
    await openMcps();
    fireEvent.click(screen.getByRole("button", { name: "Add server" }));
    fireEvent.change(screen.getByPlaceholderText("github"), {
      target: { value: "files" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(
      await screen.findByText("A local server needs a command."),
    ).toBeInTheDocument();
    expect(screen.queryByText("Add local MCP server?")).not.toBeInTheDocument();
  });
});
