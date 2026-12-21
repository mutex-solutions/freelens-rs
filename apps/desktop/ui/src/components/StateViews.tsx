export function LoadingState({ label = "Loading…" }: { label?: string }) {
  return (
    <div className="state-box" role="status">
      <div className="spinner" />
      <div>{label}</div>
    </div>
  );
}

export function ErrorState({
  message,
  onRetry,
}: {
  message: string;
  onRetry?: () => void;
}) {
  return (
    <div className="state-box" role="alert">
      <h3>Something went wrong</h3>
      <div className="state-error-text">{message}</div>
      {onRetry ? (
        <button className="btn" onClick={onRetry}>
          Retry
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
