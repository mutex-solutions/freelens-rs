/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { createElement, useMemo } from "react";
import type { ReactNode } from "react";
import type { Token, Tokens } from "marked";
import { lexMarkdown, safeMarkdownHref } from "../markdown";

function renderInline(tokens: Token[] | undefined, keyPrefix: string): ReactNode[] {
  return (tokens ?? []).map((token, index) => {
    const key = `${keyPrefix}-${token.type}-${index}`;
    switch (token.type) {
      case "text": {
        const text = token as Tokens.Text;
        if (text.tokens?.length) {
          return <span key={key}>{renderInline(text.tokens, key)}</span>;
        }
        return <span key={key}>{text.text}</span>;
      }
      case "escape":
        return <span key={key}>{(token as Tokens.Escape).text}</span>;
      case "strong":
        return <strong key={key}>{renderInline((token as Tokens.Strong).tokens, key)}</strong>;
      case "em":
        return <em key={key}>{renderInline((token as Tokens.Em).tokens, key)}</em>;
      case "del":
        return <del key={key}>{renderInline((token as Tokens.Del).tokens, key)}</del>;
      case "codespan":
        return (
          <code className="md-inline-code" key={key}>
            {(token as Tokens.Codespan).text}
          </code>
        );
      case "br":
        return <br key={key} />;
      case "checkbox": {
        const checkbox = token as Tokens.Checkbox;
        return (
          <span key={key} className="md-checkbox" aria-hidden="true">
            {checkbox.checked ? "☑" : "☐"}
          </span>
        );
      }
      case "link": {
        const link = token as Tokens.Link;
        const children = link.tokens?.length ? renderInline(link.tokens, key) : link.text;
        const href = safeMarkdownHref(link.href);
        if (!href) return <span key={key}>{children}</span>;
        return (
          <a key={key} href={href} target="_blank" rel="noopener noreferrer">
            {children}
          </a>
        );
      }
      case "image": {
        const image = token as Tokens.Image;
        const label = image.text || "image";
        const href = safeMarkdownHref(image.href);
        if (!href) {
          return (
            <span key={key} className="md-image-alt">
              [image: {label}]
            </span>
          );
        }
        // Never fetch remote images from model output; render a safe text link.
        return (
          <span key={key} className="md-image-alt">
            [image:{" "}
            <a href={href} target="_blank" rel="noopener noreferrer">
              {label}
            </a>
            ]
          </span>
        );
      }
      case "html":
        // Raw HTML from untrusted model output is shown literally, never injected.
        return <span key={key}>{(token as Tokens.HTML).text}</span>;
      default: {
        const generic = token as Tokens.Generic;
        if (generic.tokens?.length) {
          return <span key={key}>{renderInline(generic.tokens, key)}</span>;
        }
        return <span key={key}>{generic.text ?? generic.raw ?? ""}</span>;
      }
    }
  });
}

function renderBlocks(tokens: Token[] | undefined, keyPrefix: string): ReactNode[] {
  return (tokens ?? []).map((token, index) => {
    const key = `${keyPrefix}-${token.type}-${index}`;
    switch (token.type) {
      case "space":
      case "def":
        return null;
      case "heading": {
        const heading = token as Tokens.Heading;
        const level = Math.min(6, Math.max(1, heading.depth));
        return createElement(
          `h${level}`,
          { key },
          renderInline(heading.tokens, key),
        );
      }
      case "paragraph":
        return <p key={key}>{renderInline((token as Tokens.Paragraph).tokens, key)}</p>;
      case "code": {
        const code = token as Tokens.Code;
        const lang = code.lang?.trim().replace(/[^a-zA-Z0-9_+-]/g, "");
        return (
          <pre className="md-code-block" key={key} data-language={lang || undefined}>
            <code>{code.text.replace(/\n$/, "")}</code>
          </pre>
        );
      }
      case "blockquote": {
        const quote = token as Tokens.Blockquote;
        return <blockquote key={key}>{renderBlocks(quote.tokens, key)}</blockquote>;
      }
      case "list": {
        const list = token as Tokens.List;
        const items = list.items.map((item, itemIndex) => {
          const itemKey = `${key}-item-${itemIndex}`;
          const itemTokens = (item.tokens ?? []).filter((entry) => entry.type !== "checkbox");
          const start = item.task && typeof item.checked === "boolean" ? (
            <span className="md-checkbox" aria-hidden="true">
              {item.checked ? "☑" : "☐"}
            </span>
          ) : null;
          return (
            <li key={itemKey}>
              {start}
              {renderBlocks(itemTokens, itemKey)}
            </li>
          );
        });
        if (list.ordered) {
          const startNumber = typeof list.start === "number" && list.start !== 1 ? list.start : undefined;
          return (
            <ol key={key} start={startNumber}>
              {items}
            </ol>
          );
        }
        return <ul key={key}>{items}</ul>;
      }
      case "table": {
        const table = token as Tokens.Table;
        const cell = (cellToken: Tokens.TableCell, cellKey: string) => (
          <td key={cellKey} style={cellToken.align ? { textAlign: cellToken.align } : undefined}>
            {renderInline(cellToken.tokens, cellKey)}
          </td>
        );
        return (
          <div className="md-table-wrap" key={key}>
            <table>
              <thead>
                <tr>
                  {table.header.map((head, headIndex) => (
                    <th
                      key={`${key}-h-${headIndex}`}
                      style={head.align ? { textAlign: head.align } : undefined}
                    >
                      {renderInline(head.tokens, `${key}-h-${headIndex}`)}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {table.rows.map((row, rowIndex) => (
                  <tr key={`${key}-r-${rowIndex}`}>
                    {row.map((entry, cellIndex) =>
                      cell(entry, `${key}-r-${rowIndex}-c-${cellIndex}`),
                    )}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        );
      }
      case "hr":
        return <hr key={key} />;
      case "html":
        return (
          <p className="md-raw-html" key={key}>
            {(token as Tokens.HTML).text}
          </p>
        );
      case "checkbox": {
        const checkbox = token as Tokens.Checkbox;
        return (
          <span key={key} className="md-checkbox" aria-hidden="true">
            {checkbox.checked ? "☑" : "☐"}
          </span>
        );
      }
      case "text": {
        const text = token as Tokens.Text;
        if (text.tokens?.length) return <p key={key}>{renderInline(text.tokens, key)}</p>;
        return <p key={key}>{text.text}</p>;
      }
      default: {
        const generic = token as Tokens.Generic;
        if (generic.tokens?.length) return <div key={key}>{renderBlocks(generic.tokens, key)}</div>;
        return generic.text ? <p key={key}>{generic.text}</p> : null;
      }
    }
  });
}

export function Markdown({ content, className }: { content: string; className?: string }) {
  const tokens = useMemo(() => lexMarkdown(content ?? ""), [content]);
  return (
    <div className={"markdown-body" + (className ? ` ${className}` : "")}>
      {renderBlocks(tokens, "md")}
    </div>
  );
}
