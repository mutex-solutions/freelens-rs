export function LoadingState({ label = "Loading…" }: { label?: string }) {
  return (
    <div className="state-box" role="status">
      <div className="spinner" />
      <div>{label}</div>
    </div>
  );
}

function looksLikeAuthFailure(message: string): boolean {
  return (
    /\[(AuthError|Unauthorized|KubernetesStatus401)\]/.test(message) ||
    /^authentication failed:|credentials command `[^`]+` failed|cannot start credentials command|kubeconfig exec credentials command/i.test(
      message,
    )
  );
}

function looksLikeAccessDenied(message: string): boolean {
  return /\[(Forbidden|KubernetesStatus403)\]/.test(message);
}

export function ErrorState({
  message,
  onRetry,
}: {
  message: string;
  onRetry?: () => void;
}) {
  const auth = looksLikeAuthFailure(message);
  const denied = looksLikeAccessDenied(message);
  const title = auth ? "Sign-in required" : denied ? "Access denied" : "Something went wrong";
  const hint = auth
    ? "If this cluster uses SSO or an exec login plugin, complete the sign-in in your browser or with your cloud CLI (for example gcloud auth login, aws sso login or kubelogin), then retry. Browser-based prompts still open; plugins that require an interactive terminal prompt should be run in a terminal first."
    : denied
      ? "Your identity is authenticated but lacks Kubernetes RBAC permission for this request. Check the kubeconfig identity or cluster role bindings, then retry."
      : null;
  return (
    <div className="state-box" role="alert">
      <h3>{title}</h3>
      <div className="state-error-text">{message}</div>
      {hint ? <div className="state-hint">{hint}</div> : null}
      {onRetry ? (
        <button className="btn" onClick={onRetry}>
          {auth ? "Retry sign-in" : "Retry"}
        </button>
      ) : null}
    </div>
  );
}

export function EmptyState({ title, hint }: { title: string; hint?: string }) {
  return (
    <div className="state-box">
      <h3>{title}</h3>
      {hint ? <div className="state-hint">{hint}</div> : null}
    </div>
  );
}
