/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
export type UpdateDisruptiveAction = "install" | "restart";

export interface UpdateDisruptiveState {
  hasOpenDialog: boolean;
  editedYamlDrafts: number;
  nodeShells: number;
}

/** Human-readable reason the disruptive update step must wait, if any. */
export function updateDisruptiveBlockReason(
  action: UpdateDisruptiveAction,
  state: UpdateDisruptiveState,
): string | null {
  if (state.hasOpenDialog) {
    return "Finish or cancel the open dialog before continuing.";
  }
  if (state.editedYamlDrafts > 0) {
    const count = state.editedYamlDrafts;
    return `Export or copy your ${count} edited YAML draft${count === 1 ? "" : "s"}, then close ${
      count === 1 ? "it" : "them"
    } to continue.`;
  }
  if (state.nodeShells > 0) {
    return action === "restart"
      ? "Close node shells and wait for cleanup before restarting."
      : "Close node shells and wait for cleanup before installing & restarting.";
  }
  return null;
}
