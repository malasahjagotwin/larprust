// Minimal, dependency-free Markdown -> HTML renderer.
// Handles: headings, fenced code, inline code, bold/italic, links, tables,
// lists, blockquotes, hr, paragraphs. Escapes all HTML first (safe by default).

const esc = (s: string): string =>
  s.replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");

/** Inline formatting for one line of text (already HTML-escaped). */
function inline(s: string): string {
  // protect inline code
  const codes: string[] = [];
  let out = esc(s).replace(/`([^`]+)`/g, (_m, c: string) => {
    codes.push(`<code class="rounded bg-neutral-800 px-1.5 py-0.5 text-[0.85em] text-amber-300">${c}</code>`);
    return `\u0000${codes.length - 1}\u0000`;
  });
  // links [text](url)
  out = out.replace(
    /\[([^\]]+)\]\(([^)\s]+)\)/g,
    (_m, text: string, url: string) =>
      `<a href="${url}" class="text-sky-400 underline underline-offset-2 hover:text-sky-300">${text}</a>`,
  );
  // bold **x** and italic *x*
  out = out.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  out = out.replace(/(^|[^*])\*([^*\n]+)\*/g, "$1<em>$2</em>");
  // restore inline code
  out = out.replace(/\u0000(\d+)\u0000/g, (_m, i: string) => codes[Number(i)]);
  return out;
}

/** Turn ## headings into anchor ids so the sidebar can link to them. */
export function slugify(s: string): string {
  return s.toLowerCase()
    .replace(/[^a-z0-9\s-]/g, "")
    .trim()
    .replace(/\s+/g, "-")
    .slice(0, 60);
}

export interface Heading {
  level: number;
  text: string;
  id: string;
}

export interface Rendered {
  html: string;
  headings: Heading[];
}

export function renderMarkdown(src: string): Rendered {
  const lines = src.replaceAll("\r\n", "\n").split("\n");
  const out: string[] = [];
  const headings: Heading[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // fenced code block
    const fence = line.match(/^```(\w*)\s*$/);
    if (fence) {
      const lang = fence[1] || "";
      const buf: string[] = [];
      i++;
      while (i < lines.length && !/^```\s*$/.test(lines[i])) {
        buf.push(lines[i]);
        i++;
      }
      i++; // skip closing fence
      const code = esc(buf.join("\n"));
      out.push(
        `<div class="my-4 overflow-hidden rounded-lg border border-neutral-800 bg-neutral-950">` +
          `<div class="flex items-center justify-between border-b border-neutral-800 px-3 py-1.5 text-[11px] uppercase tracking-wide text-neutral-500">` +
          `<span>${esc(lang || "code")}</span>` +
          `<button type="button" class="copy-btn rounded px-2 py-0.5 text-[11px] text-neutral-400 hover:bg-neutral-800 hover:text-neutral-200" data-copy>copy</button>` +
          `</div>` +
          `<pre class="overflow-x-auto p-3 text-[13px] leading-relaxed text-neutral-200"><code>${code}</code></pre>` +
          `</div>`,
      );
      continue;
    }

    // heading
    const h = line.match(/^(#{1,4})\s+(.*)$/);
    if (h) {
      const level = h[1].length;
      const text = h[2].trim();
      const id = slugify(text) || `h${i}`;
      if (level >= 2) headings.push({ level, text, id });
      const size =
        level === 1
          ? "mt-2 mb-4 text-2xl font-semibold text-neutral-50"
          : level === 2
          ? "mt-8 mb-3 border-b border-neutral-800 pb-1.5 text-lg font-semibold text-neutral-100"
          : level === 3
          ? "mt-6 mb-2 text-base font-semibold text-neutral-100"
          : "mt-4 mb-2 text-sm font-semibold text-neutral-200";
      out.push(`<h${level} id="${id}" class="${size} scroll-mt-6">${inline(text)}</h${level}>`);
      i++;
      continue;
    }

    // horizontal rule
    if (/^(-{3,}|\*{3,}|_{3,})\s*$/.test(line)) {
      out.push(`<hr class="my-6 border-neutral-800" />`);
      i++;
      continue;
    }

    // table: header row followed by |---|---|
    if (line.includes("|") && i + 1 < lines.length && /^\s*\|?\s*:?-{2,}/.test(lines[i + 1])) {
      const cells = (l: string): string[] =>
        l.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
      const head = cells(line);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim() !== "") {
        rows.push(cells(lines[i]));
        i++;
      }
      const th = head
        .map((c) => `<th class="border-b border-neutral-700 px-3 py-2 text-left font-semibold text-neutral-200">${inline(c)}</th>`)
        .join("");
      const tr = rows
        .map(
          (r) =>
            `<tr>${r
              .map((c) => `<td class="border-b border-neutral-800 px-3 py-2 align-top text-neutral-300">${inline(c)}</td>`)
              .join("")}</tr>`,
        )
        .join("");
      out.push(
        `<div class="my-4 overflow-x-auto rounded-lg border border-neutral-800"><table class="w-full border-collapse text-sm"><thead><tr>${th}</tr></thead><tbody>${tr}</tbody></table></div>`,
      );
      continue;
    }

    // blockquote
    if (/^>\s?/.test(line)) {
      const buf: string[] = [];
      while (i < lines.length && /^>\s?/.test(lines[i])) {
        buf.push(lines[i].replace(/^>\s?/, ""));
        i++;
      }
      out.push(
        `<blockquote class="my-4 border-l-2 border-amber-500/60 pl-3 text-neutral-400">${inline(buf.join(" "))}</blockquote>`,
      );
      continue;
    }

    // unordered list
    if (/^\s*[-*+]\s+/.test(line)) {
      const buf: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
        buf.push(lines[i].replace(/^\s*[-*+]\s+/, ""));
        i++;
      }
      out.push(
        `<ul class="my-3 list-disc space-y-1 pl-5 text-neutral-300">${buf
          .map((b) => `<li>${inline(b)}</li>`)
          .join("")}</ul>`,
      );
      continue;
    }

    // ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const buf: string[] = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
        buf.push(lines[i].replace(/^\s*\d+\.\s+/, ""));
        i++;
      }
      out.push(
        `<ol class="my-3 list-decimal space-y-1 pl-5 text-neutral-300">${buf
          .map((b) => `<li>${inline(b)}</li>`)
          .join("")}</ol>`,
      );
      continue;
    }

    // blank
    if (line.trim() === "") {
      i++;
      continue;
    }

    // paragraph (merge consecutive plain lines)
    const buf: string[] = [line];
    i++;
    while (
      i < lines.length &&
      lines[i].trim() !== "" &&
      !/^(#{1,4}\s|```|>\s?|\s*[-*+]\s|\s*\d+\.\s|\|)/.test(lines[i]) &&
      !/^(-{3,}|\*{3,}|_{3,})\s*$/.test(lines[i])
    ) {
      buf.push(lines[i]);
      i++;
    }
    out.push(`<p class="my-3 leading-relaxed text-neutral-300">${inline(buf.join(" "))}</p>`);
  }

  return { html: out.join("\n"), headings };
}

/** First heading (title) + first paragraph preview, for the sidebar. */
export function extractMeta(src: string): { title: string; preview: string } {
  const lines = src.replaceAll("\r\n", "\n").split("\n");
  let title = "";
  let preview = "";
  for (const l of lines) {
    if (!title && /^#\s+/.test(l)) {
      title = l.replace(/^#\s+/, "").trim();
      continue;
    }
    if (title && !preview && l.trim() && !l.startsWith("```") && !l.startsWith("#")) {
      preview = l.trim().replace(/[*`]/g, "").slice(0, 110);
      break;
    }
  }
  return { title: title || "Untitled", preview };
}
