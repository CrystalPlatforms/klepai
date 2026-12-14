//! The Unrestricted warning gate dialog (issue #66).
//!
//! Assumptions these tests encode:
//! - Open shows the warning, the "Don't show again" checkbox, Cancel and
//!   the confirm button; closed renders nothing at all.
//! - Cancel leaves everything untouched: `onConfirm` never fires (the
//!   caller performs no invoke, the mode stays as it was).
//! - Confirm reports the checkbox: unchecked → `false`, checked → `true` —
//!   the dismissal persists only on an explicit choice.
//! - Every opening resets the checkbox: a fresh ask never inherits the
//!   previous one's dismissal.
//! - Escape closes the dialog the cancel way; the focus trap itself is the
//!   Radix dialog primitive's behavior (HITL check).

import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

import { UnrestrictedDialog } from "./UnrestrictedDialog";

function mount(
  overrides: Partial<{
    open: boolean;
    onConfirm: (dismissed: boolean) => void;
    onCancel: () => void;
  }> = {},
) {
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  const view = render(
    <UnrestrictedDialog
      open={overrides.open ?? true}
      onConfirm={overrides.onConfirm ?? onConfirm}
      onCancel={overrides.onCancel ?? onCancel}
    />,
  );
  return { onConfirm, onCancel, view };
}

describe("UnrestrictedDialog", () => {
  it("renders nothing while closed", () => {
    const { view } = mount({ open: false });
    expect(view.container.innerHTML).toBe("");
    expect(document.querySelector("[role='dialog']")).toBeNull();
  });

  it("opens with the warning, the checkbox and both actions", () => {
    mount();
    expect(
      screen.getByText("Enable Unrestricted mode?"),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/acts without asking/),
    ).toBeInTheDocument();
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    expect(
      screen.getByRole("button", { name: "Cancel" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Enable Unrestricted" }),
    ).toBeInTheDocument();
  });

  it("cancel leaves everything untouched", () => {
    const { onConfirm, onCancel } = mount();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("confirm without the checkbox reports the warning as standing", () => {
    const { onConfirm } = mount();
    fireEvent.click(screen.getByRole("checkbox"));
    fireEvent.click(screen.getByRole("checkbox"));
    // Unchecked again — the explicit state travels.
    fireEvent.click(screen.getByRole("button", { name: "Enable Unrestricted" }));
    expect(onConfirm).toHaveBeenCalledWith(false);
  });

  it("confirm with don't-show-again checked reports the dismissal", () => {
    const { onConfirm } = mount();
    fireEvent.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("checkbox")).toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "Enable Unrestricted" }));
    expect(onConfirm).toHaveBeenCalledWith(true);
  });

  it("a fresh opening never inherits the previous checkbox", () => {
    const { onConfirm, view } = mount();
    fireEvent.click(screen.getByRole("checkbox"));
    // Close and reopen — a new ask begins.
    view.rerender(
      <UnrestrictedDialog open={false} onConfirm={onConfirm} onCancel={() => {}} />,
    );
    view.rerender(
      <UnrestrictedDialog open onConfirm={onConfirm} onCancel={() => {}} />,
    );
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    fireEvent.click(screen.getByRole("button", { name: "Enable Unrestricted" }));
    expect(onConfirm).toHaveBeenCalledWith(false);
  });

  it("escape closes the dialog the cancel way", () => {
    const { onConfirm, onCancel } = mount();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onConfirm).not.toHaveBeenCalled();
  });
});
