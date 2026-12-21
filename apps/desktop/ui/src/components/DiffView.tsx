export function DiffView({ diff }: { diff: string }) {
  if (!diff.trim()) {
    return <div className="diff-empty">No textual diff for this change.</div>;
  }
  const lines = diff.replace(/\n$/, "").split("\n");
  return (
    <pre className="diff-view" aria-label="Unified diff">
      {lines.map((line, index) => {
        let cls = "diff-line";
        if (
          line.startsWith("+++") ||
          line.startsWith("---") ||
          line.startsWith("@@") ||
          line.startsWith("diff ") ||
          line.startsWith("index ")
        ) {
          cls += " diff-meta";
        } else if (line.startsWith("+")) {
          cls += " diff-add";
        } else if (line.startsWith("-")) {
          cls += " diff-del";
        }
        return (
          <div key={index} className={cls}>
            {line === "" ? " " : line}
          </div>
        );
      })}
    </pre>
  );
}
