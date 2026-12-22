// WhatsNewDialog (issue #85) — the one-time announcement after an update.
//
// Rendered by App.tsx when checkWhatsNew() finds items at app start; the
// trigger logic (version change vs. localStorage) lives in lib/whatsNew.ts.
// This component is presentation + the close path: closing marks the
// version seen (one-time = until seen — a user who quits before reading
// gets the modal once more) and reports onClose so the app unmounts it.
// The three link buttons open the Website, the GitHub repo and the
// landing's changelog; none of them closes — browsing is non-destructive.

import { openUrl } from "@tauri-apps/plugin-opener";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { markVersionSeen, CHANGELOG_URL, GITHUB_URL, WEBSITE_URL, type WhatsNewItem } from "@/lib/whatsNew";

interface WhatsNewDialogProps {
  /** The version being announced (renders in the title). */
  version: string;
  /** The authored items for that version — already filtered by the lib's
   * due check; the dialog renders whatever it is given. */
  items: WhatsNewItem[];
  /** The external-opener seam — tests assert the URLs through it. */
  openExternal?: (url: string) => void;
  onClose: () => void;
}

export function WhatsNewDialog({
  version,
  items,
  openExternal = openUrl,
  onClose,
}: WhatsNewDialogProps) {
  const close = () => {
    markVersionSeen(version);
    onClose();
  };

  return (
    <Dialog
      open
      onOpenChange={(next) => {
        if (!next) close();
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>What's new in Klepai {version}</DialogTitle>
          <DialogDescription>
            This update brings a few changes worth knowing about.
          </DialogDescription>
        </DialogHeader>

        <ul className="space-y-2.5">
          {items.map((item) => (
            <li key={item.title} className="space-y-0.5">
              <p className="text-sm font-medium">{item.title}</p>
              <p className="text-xs text-muted-foreground">{item.description}</p>
            </li>
          ))}
        </ul>

        <DialogFooter className="sm:justify-between">
          {/* The three doors out — never closing, never destructive. */}
          <div className="flex gap-2">
            <Button variant="outline" size="sm" onClick={() => openExternal(WEBSITE_URL)}>
              Website
            </Button>
            <Button variant="outline" size="sm" onClick={() => openExternal(GITHUB_URL)}>
              GitHub
            </Button>
            <Button variant="outline" size="sm" onClick={() => openExternal(CHANGELOG_URL)}>
              Changelog
            </Button>
          </div>
          <Button size="sm" onClick={close}>
            Got it
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
