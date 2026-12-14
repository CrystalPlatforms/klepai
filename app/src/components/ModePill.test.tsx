//! ModePill accents (issue #63).
//!
//! Assumptions these tests encode:
//! - An active Unrestricted pill renders the red (destructive) family —
//!   the same shape as Agent/Natural, only the accent differs.
//! - The default accent is unchanged: an active primary pill stays the
//!   primary family and never picks up the destructive look.
//! - An inactive pill is neutral in both accents; `aria-pressed` carries
//!   the active state; a disabled pill keeps the click off.

import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import "@testing-library/jest-dom/vitest";

import { ModePill } from "./ChatPane";

describe("ModePill", () => {
  it("renders an active Unrestricted (red accent) with the destructive family", () => {
    render(
      <ModePill
        label="Unrestricted"
        active
        disabled={false}
        onClick={() => {}}
        accent="red"
      />,
    );
    const pill = screen.getByRole("button", { name: "Unrestricted" });
    expect(pill).toHaveAttribute("aria-pressed", "true");
    expect(pill.className).toContain("text-destructive");
    expect(pill.className).toContain("border-destructive");
    expect(pill.className).not.toContain("border-primary");
  });

  it("keeps the default active accent the primary family", () => {
    render(
      <ModePill label="Agent" active disabled={false} onClick={() => {}} />,
    );
    const pill = screen.getByRole("button", { name: "Agent" });
    expect(pill).toHaveAttribute("aria-pressed", "true");
    expect(pill.className).toContain("border-primary");
    expect(pill.className).not.toContain("destructive");
  });

  it("renders an inactive pill neutral in both accents", () => {
    render(
      <>
        <ModePill label="Natural" active={false} disabled={false} onClick={() => {}} />
        <ModePill
          label="Unrestricted"
          active={false}
          disabled={false}
          onClick={() => {}}
          accent="red"
        />
      </>,
    );
    for (const name of ["Natural", "Unrestricted"]) {
      const pill = screen.getByRole("button", { name });
      expect(pill).toHaveAttribute("aria-pressed", "false");
      expect(pill.className).toContain("text-muted-foreground");
      expect(pill.className).not.toContain("destructive");
    }
  });

  it("stays clickable while enabled and refuses clicks while disabled", () => {
    const onClick = vi.fn();
    const { rerender } = render(
      <ModePill label="Agent" active={false} disabled={false} onClick={onClick} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Agent" }));
    expect(onClick).toHaveBeenCalledTimes(1);

    rerender(<ModePill label="Agent" active={false} disabled onClick={onClick} />);
    expect(screen.getByRole("button", { name: "Agent" })).toBeDisabled();
    expect(onClick).toHaveBeenCalledTimes(1);
  });
});
