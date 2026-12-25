import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderApp } from "./utils";

describe("mobile navigation", () => {
  it("opens from the menu button, navigates and closes", async () => {
    const user = userEvent.setup();
    const { router } = renderApp("/");
    await user.click(await screen.findByRole("button", { name: "Open navigation" }));
    const sheet = await screen.findByRole("dialog", { name: "Navigation" });
    await user.click(within(sheet).getByRole("link", { name: "Operation history" }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/history"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Navigation" })).not.toBeInTheDocument());
  });

  it("closes with Escape and returns focus to the button", async () => {
    const user = userEvent.setup();
    renderApp("/");
    const button = await screen.findByRole("button", { name: "Open navigation" });
    await user.click(button);
    await screen.findByRole("dialog", { name: "Navigation" });
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Navigation" })).not.toBeInTheDocument());
    expect(button).toHaveFocus();
  });
});
