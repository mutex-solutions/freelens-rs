/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { useLayoutEffect, useRef } from "react";
import type { KeyboardEvent, SyntheticEvent } from "react";
import { observer } from "mobx-react";
import { store } from "../store";
import { ActionDialog } from "./ActionDialog";
import { ApprovalModal } from "./ApprovalModal";
import { Toast } from "./Toast";

// These forms only use native buttons and form fields as tab stops.
const tabStops = ":is(button, input, select, textarea):enabled";

export const ChangeDialog = observer(function ChangeDialog() {
  const ref = useRef<HTMLDialogElement>(null);
  const plan = store.approvalPlan;
  const action = store.actionDialog;
  const phase = plan ? store.approvalStage : store.actionCreating;

  useLayoutEffect(() => {
    const dialog = ref.current!;
    // Fall back to the saved YAML opener only if focus was lost during planning.
    const opener = document.activeElement === document.body ? store.approvalReturnFocus : null;
    // Keep the same modal open through the form-to-review transition to retain its opener.
    dialog.showModal();
    return () => {
      dialog.close();
      if (opener?.isConnected && !opener.matches(":disabled")) opener.focus();
    };
  }, []);

  useLayoutEffect(() => {
    const dialog = ref.current!;
    const active = document.activeElement;
    const initial = dialog.querySelector<HTMLElement>(`[data-initial-focus]${tabStops}`);
    const first = dialog.querySelector<HTMLElement>(tabStops);
    // showModal initially picks the first control; a form can prefer its primary field.
    if (!dialog.contains(active) || active === dialog || active?.matches(":disabled") || active === first) {
      (initial ?? first ?? dialog).focus();
    }
  }, [action, plan, phase]);

  function cancelChange(event: SyntheticEvent<HTMLDialogElement>) {
    event.preventDefault();
    if (store.approvalPlan) store.closeApprovalModal();
    else store.closeActionDialog();
  }

  function handleKeyDown(event: KeyboardEvent<HTMLDialogElement>) {
    if (event.key === "Escape") {
      // Repeated Escape can trigger native cancellation that cannot be prevented later.
      cancelChange(event);
      return;
    }
    if (event.key === "Enter" && event.repeat && !(event.target instanceof HTMLTextAreaElement)) {
      // A held key must not activate controls that receive focus in the next dialog stage.
      event.preventDefault();
      return;
    }
    if (event.key !== "Tab") return;
    const dialog = event.currentTarget;
    const stops = dialog.querySelectorAll<HTMLElement>(tabStops);
    const first = stops[0];
    const last = stops[stops.length - 1];
    const active = document.activeElement;
    if (!first || active === dialog || active === (event.shiftKey ? first : last)) {
      event.preventDefault();
      ((event.shiftKey ? last : first) ?? dialog).focus();
    }
  }

  return (
    <dialog
      ref={ref}
      className="change-dialog"
      aria-label={plan ? "Change approval" : action?.title}
      onKeyDown={handleKeyDown}
      onCancel={cancelChange}
    >
      {plan ? <ApprovalModal /> : <ActionDialog />}
      <Toast />
    </dialog>
  );
});
