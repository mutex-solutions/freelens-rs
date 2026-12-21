import { observer } from "mobx-react";
import { store } from "../store";

export const Toast = observer(function Toast() {
  const toast = store.toast;
  if (!toast) return null;
  return (
    <div
      className={`toast toast-${toast.kind}`}
      role="status"
      onClick={() => store.dismissToast()}
      title="Click to dismiss"
    >
      {toast.text}
    </div>
  );
});
