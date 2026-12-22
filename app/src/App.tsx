import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

import type { Conversation, McpStatusSnapshot, SearchHit } from "@/types";
import { Sidebar } from "@/components/Sidebar";
import { ChatPane } from "@/components/ChatPane";
import { DetailPane } from "@/components/DetailPane";
import { SettingsDialog } from "@/components/SettingsDialog";
import { UpdateBanner } from "@/components/UpdateBanner";
import { WhatsNewDialog } from "@/components/WhatsNewDialog";
import { trackAppOpen } from "@/lib/analytics";
import { MCP_STATUS_EVENT, mcpStatus } from "@/lib/mcp";
import { checkWhatsNew, type WhatsNewItem } from "@/lib/whatsNew";
import {
  LIFECYCLE_EVENT,
  BANNER_ACTIVATE_EVENT,
  activateNotificationConversation,
  buildNotification,
  deliverNotification,
  initBannerDelivery,
  initNativeClickHandling,
  setNotificationNavigator,
  shouldNotify,
  type LifecyclePayload,
} from "@/lib/notifications";
import { notificationsEnabled } from "@/lib/settings";

/** A pending "open this conversation scrolled to this message" request. */
interface JumpTarget {
  conversationId: number;
  messageId: number;
}

export default function App() {
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [jumpTarget, setJumpTarget] = useState<JumpTarget | null>(null);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [detailsOpen, setDetailsOpen] = useState(true);
  const [settingsOpen, setSettingsOpen] = useState(false);
  /** Conversations still generating in the background (issue #21) — the
   * sidebar badges them so the work stays visible from any chat. */
  const [streamingIds, setStreamingIds] = useState<Set<number>>(new Set());
  /** Conversations whose last generation failed (issue #23) — the sidebar
   * marks them with the error loader until the next send clears it. */
  const [errorIds, setErrorIds] = useState<Set<number>>(new Set());
  /** Conversations with a pending permission ask (v0.1.1, issue #56) — the
   * sidebar shows the blue needs-input status regardless of the Settings
   * toggle and regardless of which conversation is open. Driven by the
   * global lifecycle events, so background conversations show it too. */
  const [needsInputIds, setNeedsInputIds] = useState<Set<number>>(new Set());
  /** The MCP connection snapshot (v0.1.4, issue #80): pulled once on mount
   * and replaced wholesale by every `mcp-status-changed` flip — the red
   * dots, the MCPs tab rows and the "Starting MCPs…" placeholder all render
   * from this one object. Null until the first pull lands; every consumer
   * treats null as "no MCP state to show". */
  const [mcpSnapshot, setMcpSnapshot] = useState<McpStatusSnapshot | null>(null);
  /** The one-time "what's new" modal (issue #85): populated by one app-start
   * check — non-null only when an update landed and the release has an
   * authored announcement. */
  const [whatsNew, setWhatsNew] = useState<{ version: string; items: WhatsNewItem[] } | null>(
    null,
  );

  useEffect(() => {
    void checkWhatsNew().then((items) => {
      if (items !== null) setWhatsNew(items);
    });
  }, []);

  // ---- Notification decision layer (issue #52) ----------------------------
  // The global conversation-lifecycle listener decides per event whether to
  // notify: only when the conversation is in the background (a different
  // one is on screen, or the window is unfocused/minimized) and the
  // Settings toggle is on. The decision reads live values through refs so
  // the listener subscribes once and never misses an event on re-render.

  /** Mirrors the focused state of the Klepai window. */
  const [windowVisible, setWindowVisible] = useState(true);
  const selectedIdRef = useRef(selectedId);
  const windowVisibleRef = useRef(windowVisible);
  /** Mirrors the Settings toggle (read on the hot event path). */
  const enabledRef = useRef(notificationsEnabled());

  useEffect(() => {
    selectedIdRef.current = selectedId;
  }, [selectedId]);

  useEffect(() => {
    windowVisibleRef.current = windowVisible;
  }, [windowVisible]);

  // Window focus/blur — the payload IS the new focused state.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void getCurrentWindow()
      .onFocusChanged(({ payload: focused }) => setWindowVisible(focused))
      .then((fn) => {
        unlisten = fn;
      });
    return () => unlisten?.();
  }, []);

  // The Settings toggle broadcasts after every flip (issue #50); re-read
  // the stored value so the listener always sees the current preference.
  useEffect(() => {
    const sync = () => {
      enabledRef.current = notificationsEnabled();
    };
    sync();
    window.addEventListener("klepai:notifications-changed", sync);
    return () => window.removeEventListener("klepai:notifications-changed", sync);
  }, []);

  useEffect(() => {
    // StrictMode dev double-mount: the first mount's cleanup runs BEFORE its
    // listen() promise resolves, so the plain `unlisten?.()` cleanup leaks
    // that listener — every lifecycle event was then handled twice and each
    // notification went out as two identical banners. The disposed flag
    // (the NotificationBannerHost pattern) unsubscribes a late-resolved
    // listener instead of leaking it.
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<LifecyclePayload>(LIFECYCLE_EVENT, async (event) => {
      const payload = event.payload;
      // Sidebar needs-input status (issue #56): pure UI state — it tracks
      // the events no matter what the notification toggle says. Finished
      // leaves no trace on the card.
      if (payload.kind === "needs_input" || payload.kind === "needs_input_cleared") {
        const add = payload.kind === "needs_input";
        setNeedsInputIds((current) => {
          if (add ? current.has(payload.conversation_id) : !current.has(payload.conversation_id)) {
            return current;
          }
          const next = new Set(current);
          if (add) {
            next.add(payload.conversation_id);
          } else {
            next.delete(payload.conversation_id);
          }
          return next;
        });
      }

      let minimized = false;
      try {
        minimized = await getCurrentWindow().isMinimized();
      } catch {
        minimized = false;
      }
      const decision = {
        selectedId: selectedIdRef.current,
        windowVisible: windowVisibleRef.current && !minimized,
        enabled: enabledRef.current,
      };
      if (!shouldNotify(payload, decision)) return;
      const content = buildNotification(payload);
      if (content) void deliverNotification(content);
    }).then((fn) => {
      if (disposed) {
        fn();
        return;
      }
      unlisten = fn;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // MCP status plumbing (issue #80): one initial pull, then every flip of
  // the manager's snapshot replaces the state wholesale — no polling loop.
  // The disposed flag is the NotificationBannerHost pattern: StrictMode's
  // dev double-mount would otherwise leak a late-resolved listener and
  // double every status update.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void mcpStatus()
      .then((snapshot) => {
        if (!disposed) setMcpSnapshot(snapshot);
      })
      .catch((error) => console.error("Failed to load MCP status:", error));
    void listen<McpStatusSnapshot>(MCP_STATUS_EVENT, (event) => {
      setMcpSnapshot(event.payload);
    }).then((fn) => {
      if (disposed) {
        fn();
        return;
      }
      unlisten = fn;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const refresh = useCallback(async () => {
    try {
      setConversations(await invoke<Conversation[]>("list_conversations"));
    } catch (error) {
      console.error("Failed to load conversations:", error);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // One anonymous launch count per production run (issue #31).
  useEffect(() => {
    trackAppOpen();
  }, []);

  // Register the Windows/Linux banner delivery (issue #53) — the sink is
  // invoked by the decision layer (issue #52); the window itself is only
  // created on the first accepted notification.
  useEffect(() => {
    const disposeBanner = initBannerDelivery();
    // Native clicks (macOS, issue #55) must be wired before the first
    // notification is sent — the plugin only reports clicks for
    // notifications posted while a listener existed.
    initNativeClickHandling();
    return disposeBanner;
  }, []);

  const handleCreate = async () => {
    try {
      const created = await invoke<Conversation>("create_conversation");
      await refresh();
      setSelectedId(created.id);
    } catch (error) {
      console.error("Failed to create conversation:", error);
    }
  };

  const handleRename = async (id: number, title: string) => {
    try {
      await invoke("rename_conversation", { id, title });
      await refresh();
    } catch (error) {
      console.error("Failed to rename conversation:", error);
    }
  };

  /** ChatPane reports generations starting and finishing; a deleted
   * conversation drops its badge with it. */
  const handleStreamingChanged = useCallback((id: number, streaming: boolean) => {
    setStreamingIds((current) => {
      if (streaming ? current.has(id) : !current.has(id)) return current;
      const next = new Set(current);
      if (streaming) {
        next.add(id);
      } else {
        next.delete(id);
      }
      return next;
    });
  }, []);

  /** ChatPane reports failures — the sidebar shows the error mark; the
   * next send in that conversation clears it. */
  const handleErrorChanged = useCallback((id: number, hasError: boolean) => {
    setErrorIds((current) => {
      if (hasError ? current.has(id) : !current.has(id)) return current;
      const next = new Set(current);
      if (hasError) {
        next.add(id);
      } else {
        next.delete(id);
      }
      return next;
    });
  }, []);

  const handleDelete = async (id: number) => {
    try {
      await invoke("delete_conversation", { id });
      await refresh();
      setSelectedId((current) => (current === id ? null : current));
      setStreamingIds((current) => {
        if (!current.has(id)) return current;
        const next = new Set(current);
        next.delete(id);
        return next;
      });
      setErrorIds((current) => {
        if (!current.has(id)) return current;
        const next = new Set(current);
        next.delete(id);
        return next;
      });
      setNeedsInputIds((current) => {
        if (!current.has(id)) return current;
        const next = new Set(current);
        next.delete(id);
        return next;
      });
    } catch (error) {
      console.error("Failed to delete conversation:", error);
    }
  };

  /** Opens a conversation by clicking its row — a pending jump for a
   * different conversation is stale and cleared. Stable: it is also the
   * shared click-behavior navigator (issue #54). */
  const handleSelect = useCallback((id: number) => {
    setJumpTarget((current) =>
      current && current.conversationId !== id ? null : current,
    );
    setSelectedId(id);
  }, []);

  // Shared click behavior (issue #54): BOTH deliveries funnel through
  // activateNotificationConversation — the banner over the
  // klepai:banner-activate event, the native notification over the
  // plugin's action callback (issue #55). The navigator is the existing
  // conversation-switching path, so the behavior is identical everywhere.
  useEffect(() => {
    setNotificationNavigator(handleSelect);
    return () => setNotificationNavigator(null);
  }, [handleSelect]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<{ conversationId: number }>(BANNER_ACTIVATE_EVENT, (event) => {
      void activateNotificationConversation(event.payload.conversationId);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => unlisten?.();
  }, []);

  /** Opens the hit's conversation and asks ChatPane to scroll to it. */
  const handleJumpTo = (hit: SearchHit) => {
    setJumpTarget({ conversationId: hit.conversation_id, messageId: hit.message_id });
    setSelectedId(hit.conversation_id);
  };

  const selected = conversations.find((c) => c.id === selectedId) ?? null;

  return (
    <div className="flex h-screen">
      <Sidebar
        conversations={conversations}
        selectedId={selectedId}
        streamingIds={streamingIds}
        errorIds={errorIds}
        needsInputIds={needsInputIds}
        mcpSnapshot={mcpSnapshot}
        open={sidebarOpen}
        onSelect={handleSelect}
        onCreate={handleCreate}
        onRename={handleRename}
        onDelete={handleDelete}
        onClose={() => setSidebarOpen(false)}
        onOpenSettings={() => setSettingsOpen(true)}
        onJumpTo={handleJumpTo}
      />
      <ChatPane
        conversation={selected}
        sidebarOpen={sidebarOpen}
        onOpenSidebar={() => setSidebarOpen(true)}
        detailsOpen={detailsOpen}
        onOpenDetails={() => setDetailsOpen(true)}
        onConversationsChanged={() => void refresh()}
        onDelete={handleDelete}
        onSelectConversation={setSelectedId}
        jumpTarget={jumpTarget}
        onJumpHandled={() => setJumpTarget(null)}
        onStreamingChanged={handleStreamingChanged}
        onErrorChanged={handleErrorChanged}
        mcpSnapshot={mcpSnapshot}
      />
      <DetailPane
        conversation={selected}
        open={detailsOpen}
        onClose={() => setDetailsOpen(false)}
        onConversationsChanged={() => void refresh()}
      />
      <SettingsDialog
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
        onServersChanged={() => void refresh()}
        mcpSnapshot={mcpSnapshot}
      />
      {/* Update-available banner (issue #44): one quiet check at app start;
          quiet and error verdicts render nothing. */}
      <UpdateBanner />
      {/* The one-time update modal (issue #85): unmounting on close is the
          dismissal — the version was marked seen inside. */}
      {whatsNew !== null && (
        <WhatsNewDialog
          version={whatsNew.version}
          items={whatsNew.items}
          onClose={() => setWhatsNew(null)}
        />
      )}
    </div>
  );
}
