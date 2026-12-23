/**
 * Copyright (c) Freelens Authors. All rights reserved.
 * Licensed under MIT License. See LICENSE in root directory for more information.
 */
import { marked } from "marked";

/** Only allow explicit safe link schemes in model output. */
export function safeMarkdownHref(href: string): string | null {
  const cleaned = href.trim();
  if (!cleaned || /[\u0000-\u001f\u007f]/.test(cleaned)) return null;
  const lower = cleaned.toLowerCase();
  if (lower.startsWith("https://") || lower.startsWith("http://") || lower.startsWith("mailto:")) {
    return cleaned;
  }
  return null;
}

export function lexMarkdown(markdown: string) {
  return marked.lexer(markdown ?? "", { gfm: true, breaks: true });
}
