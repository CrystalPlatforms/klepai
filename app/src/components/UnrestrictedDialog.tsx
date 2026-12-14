import { useEffect, useState } from "react";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

/** The Unrestricted warning gate (issue #66): every transition into the
 * mode — from the composer cycle or the Details pill — stops here until
 * "don't show again" is checked. Cancel closes without any invoke, so the
 * conversation keeps its current mode; Confirm reports the checkbox so the
 * caller can persist the dismissal. Radix supplies the focus trap and the
 * Escape path; Enter lands on Confirm, matching every confirmation dialog
 * in the app. The copy awaits the owner's approval at HITL review. */
export function UnrestrictedDialog({
  open,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  /** Enables the mode; the argument is the "don't show again" checkbox. */
  onConfirm: (dismissed: boolean) => void;
  /** Leaves the mode untouched — no invoke. */
  onCancel: () => void;
}) {
  const [dismissed, setDismissed] = useState(false);
  // A fresh ask never inherits the previous one's checkbox: every opening
  // resets it, so the dismissal is always an explicit choice.
  useEffect(() => {
    if (open) setDismissed(false);
  }, [open]);

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) onCancel();
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Enable Unrestricted mode?</DialogTitle>
          <DialogDescription>
            In this mode the agent acts without asking — every command and
            file change runs with zero confirmations, in this conversation
            only. Use it only for work you fully trust.
          </DialogDescription>
        </DialogHeader>
        <label className="flex select-none items-center gap-2 text-sm text-muted-foreground">
          <input
            type="checkbox"
            checked={dismissed}
            onChange={(event) => setDismissed(event.target.checked)}
            className="accent-destructive"
          />
          Don&apos;t show again
        </label>
        <DialogFooter>
          <Button variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
          <Button autoFocus onClick={() => onConfirm(dismissed)}>
            Enable Unrestricted
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
