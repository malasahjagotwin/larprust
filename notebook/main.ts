// LarpRust notebook — Deno 2, pure TypeScript.
// No JS files, no HTML files: every page is a TS string produced here.
// Run:  deno run --allow-read --allow-net --allow-env main.ts
//       (or `deno task start`)

import { extractMeta, renderMarkdown, type Heading } from "./markdown.ts";

const NOTEBOOK_DIR = new URL("./", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const PORT = Number(Deno.env.get("PORT") ?? "8787");
const HOST = Deno.env.get("HOST") ?? "127.0.0.1";

// ---------------------------------------------------------------- data

interface Doc {
  slug: string;
  file: string;
  title: string;
  preview: string;
  body: string;
  headings: Heading[];
  order: number;
}

async function loadDocs(): Promise<Doc[]> {
  const docs: Doc[] = [];
  for await (const entry of Deno.readDir(NOTEBOOK_DIR)) {
    if (!entry.isFile || !entry.name.endsWith(".md")) continue;
    const body = await Deno.readTextFile(`${NOTEBOOK_DIR}/${entry.name}`);
    const { title, preview } = extractMeta(body);
    const { headings } = renderMarkdown(body);
    const m = entry.name.match(/^(\d+)/);
    docs.push({
      slug: entry.name.replace(/\.md$/, ""),
      file: entry.name,
      title: title.replace(/^LarpRust\s*[—-]\s*/, ""),
      preview,
      body,
      headings,
      order: m ? Number(m[1]) : entry.name === "README" ? 0 : 99,
    });
  }
  docs.sort((a, b) => a.order - b.order || a.slug.localeCompare(b.slug));
  return docs;
}

// ---------------------------------------------------------------- view

const shell = (title: string, body: string): string =>
  `<!doctype html>
<html lang="id" class="dark">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>${title}</title>
<style>/*__CSS__*/</style>
</head>
<body class="min-h-screen bg-neutral-950 text-neutral-200 antialiased">
${body}
</body>
</html>`;

// Tailwind classes used by the pages (kept in one place so the CSS builder
// can emit exactly what is needed without a build step).

function sidebar(docs: Doc[], active: string): string {
  const items = docs
    .map((d) => {
      const isActive = d.slug === active;
      const badge = d.slug === "README" ? "start" : d.slug.split("-")[0];
      return `<a href="/d/${d.slug}" class="group flex gap-2 rounded-lg px-3 py-2 text-sm transition ${
        isActive
          ? "bg-amber-500/10 text-amber-300 ring-1 ring-amber-500/30"
          : "text-neutral-400 hover:bg-neutral-900 hover:text-neutral-200"
      }">
        <span class="mt-0.5 shrink-0 font-mono text-[11px] ${
        isActive ? "text-amber-400" : "text-neutral-600 group-hover:text-neutral-500"
      }">${badge}</span>
        <span class="leading-snug">${escapeHtml(d.title)}</span>
      </a>`;
    })
    .join("");

  return `<aside class="fixed inset-y-0 left-0 z-20 hidden w-72 flex-col border-r border-neutral-800 bg-neutral-950/95 lg:flex">
  <div class="border-b border-neutral-800 px-5 py-4">
    <a href="/" class="flex items-center gap-2">
      <span class="grid h-8 w-8 place-items-center rounded-lg bg-amber-500/15 font-mono text-sm font-bold text-amber-400">LR</span>
      <span class="text-sm font-semibold tracking-tight text-neutral-100">LarpRust notebook</span>
    </a>
    <p class="mt-2 text-[11px] leading-relaxed text-neutral-500">C2 stresser.cv — coordinator, bots, smart proxy</p>
  </div>
  <nav class="flex-1 space-y-0.5 overflow-y-auto px-2 py-3">${items}</nav>
  <div class="border-t border-neutral-800 px-5 py-3 text-[11px] text-neutral-600">Deno + TypeScript · tanpa HTML</div>
</aside>`;
}

function docPage(docs: Doc[], doc: Doc): string {
  const { html, headings } = renderMarkdown(doc.body);
  const toc = headings
    .filter((h) => h.level === 2)
    .map(
      (h) =>
        `<a href="#${h.id}" class="block rounded px-2 py-1 text-xs text-neutral-500 hover:bg-neutral-900 hover:text-neutral-300">${escapeHtml(h.text)}</a>`,
    )
    .join("");

  const body = `<div class="lg:pl-72">
    ${sidebar(docs, doc.slug)}
    <header class="sticky top-0 z-10 flex items-center gap-3 border-b border-neutral-800 bg-neutral-950/80 px-4 py-3 backdrop-blur lg:px-8">
      <a href="/" class="text-xs text-neutral-500 hover:text-neutral-300 lg:hidden">← index</a>
      <span class="font-mono text-xs text-neutral-600">${escapeHtml(doc.file)}</span>
      <a href="/raw/${doc.slug}" class="ml-auto text-xs text-neutral-500 hover:text-sky-400">raw md</a>
    </header>
    <div class="flex gap-8 px-4 py-6 lg:px-8">
      <article class="min-w-0 max-w-3xl flex-1 text-[15px]">${html}</article>
      <nav class="hidden w-52 shrink-0 xl:block">
        <p class="mb-2 text-[11px] font-semibold uppercase tracking-wider text-neutral-600">On this page</p>
        <div class="sticky top-16 space-y-0.5">${toc || '<span class="text-xs text-neutral-700">—</span>'}</div>
      </nav>
    </div>
  </div>
  <script>/*__JS__*/</script>`;

  return shell(`${escapeHtml(doc.title)} — LarpRust notebook`, body);
}

function indexPage(docs: Doc[]): string {
  const cards = docs
    .map(
      (d) => `<a href="/d/${d.slug}" class="group flex flex-col rounded-xl border border-neutral-800 bg-neutral-900/40 p-4 transition hover:border-amber-500/40 hover:bg-neutral-900">
      <div class="flex items-center gap-2">
        <span class="rounded bg-neutral-800 px-1.5 py-0.5 font-mono text-[11px] text-amber-400">${
        d.slug === "README" ? "start" : d.slug.split("-")[0]
      }</span>
        <h2 class="text-sm font-semibold text-neutral-100 group-hover:text-amber-300">${escapeHtml(d.title)}</h2>
      </div>
      <p class="mt-2 line-clamp-2 text-xs leading-relaxed text-neutral-500">${escapeHtml(d.preview)}</p>
    </a>`,
    )
    .join("");

  const body = `<div class="lg:pl-72">
    ${sidebar(docs, "README")}
    <main class="mx-auto max-w-5xl px-4 py-10 lg:px-8">
      <p class="font-mono text-xs uppercase tracking-widest text-amber-500/80">notebook</p>
      <h1 class="mt-2 text-3xl font-semibold tracking-tight text-neutral-50">Catatan pengembangan LarpRust</h1>
      <p class="mt-3 max-w-2xl text-sm leading-relaxed text-neutral-400">
        Semua yang dibutuhkan untuk menjalankan, memperbaiki, dan deploy ulang C2 stresser.cv:
        command, arsitektur, proxy pool, jebakan API, dan riwayat kejadian.
      </p>
      <div class="mt-8 grid gap-3 sm:grid-cols-2">${cards}</div>
    </main>
  </div>`;

  return shell("LarpRust notebook", body);
}

function notFound(): string {
  return shell(
    "404 — LarpRust notebook",
    `<main class="grid min-h-screen place-items-center px-6 text-center">
      <div>
        <p class="font-mono text-5xl font-bold text-neutral-800">404</p>
        <p class="mt-3 text-sm text-neutral-400">Halaman tidak ada.</p>
        <a href="/" class="mt-5 inline-block rounded-lg bg-amber-500/15 px-4 py-2 text-sm text-amber-300 ring-1 ring-amber-500/30 hover:bg-amber-500/25">kembali ke index</a>
      </div>
    </main>`,
  );
}

// ---------------------------------------------------------------- css/js

/**
 * Tailwind "runtime": tiny scanner over the rendered markup to collect class
 * names, then map each class to a rule from a static table. This keeps the
 * project single-language (TS only) and avoids a Node build step entirely.
 */
const RULES: Record<string, string> = {
  // layout
  "min-h-screen": "min-height:100vh",
  "grid": "display:grid",
  "place-items-center": "place-items:center",
  "flex": "display:flex",
  "flex-col": "flex-direction:column",
  "flex-1": "flex:1 1 0%",
  "flex-wrap": "flex-wrap:wrap",
  "hidden": "display:none",
  "block": "display:block",
  "inline-block": "display:inline-block",
  "fixed": "position:fixed",
  "sticky": "position:sticky",
  "inset-y-0": "top:0;bottom:0",
  "left-0": "left:0",
  "top-0": "top:0",
  "top-16": "top:4rem",
  "z-10": "z-index:10",
  "z-20": "z-index:20",
  "mx-auto": "margin-left:auto;margin-right:auto",
  "min-w-0": "min-width:0",
  "shrink-0": "flex-shrink:0",
  "items-center": "align-items:center",
  "items-start": "align-items:flex-start",
  "justify-between": "justify-content:space-between",
  "overflow-hidden": "overflow:hidden",
  "overflow-y-auto": "overflow-y:auto",
  "overflow-x-auto": "overflow-x:auto",
  "gap-0.5": "gap:0.125rem",
  "gap-1": "gap:0.25rem",
  "gap-2": "gap:0.5rem",
  "gap-3": "gap:0.75rem",
  "gap-8": "gap:2rem",
  "space-y-0.5 > * + *": "margin-top:0.125rem",
  "space-y-1 > * + *": "margin-top:0.25rem",
  "space-y-3 > * + *": "margin-top:0.75rem",
  "space-y-5 > * + *": "margin-top:1.25rem",
  "list-disc": "list-style:disc",
  "w-full": "width:100%",
  "border-t": "border-top:1px solid #262626",
  "scroll-mt-6": "scroll-margin-top:1.5rem",
  "tracking-wider": "letter-spacing:0.05em",
  "ring-amber-500/30": "box-shadow:0 0 0 1px rgba(245,158,11,.3)",
  "copy-btn": "cursor:pointer",
  // sizing
  "w-8": "width:2rem",
  "w-52": "width:13rem",
  "w-72": "width:18rem",
  "h-8": "height:2rem",
  "max-w-2xl": "max-width:42rem",
  "max-w-3xl": "max-width:48rem",
  "max-w-5xl": "max-width:64rem",
  // spacing
  "p-3": "padding:0.75rem",
  "p-4": "padding:1rem",
  "px-1": "padding-left:0.25rem;padding-right:0.25rem",
  "px-1.5": "padding-left:0.375rem;padding-right:0.375rem",
  "px-2": "padding-left:0.5rem;padding-right:0.5rem",
  "px-3": "padding-left:0.75rem;padding-right:0.75rem",
  "px-4": "padding-left:1rem;padding-right:1rem",
  "px-5": "padding-left:1.25rem;padding-right:1.25rem",
  "px-6": "padding-left:1.5rem;padding-right:1.5rem",
  "py-0.5": "padding-top:0.125rem;padding-bottom:0.125rem",
  "py-1": "padding-top:0.25rem;padding-bottom:0.25rem",
  "py-1.5": "padding-top:0.375rem;padding-bottom:0.375rem",
  "py-2": "padding-top:0.5rem;padding-bottom:0.5rem",
  "py-3": "padding-top:0.75rem;padding-bottom:0.75rem",
  "py-4": "padding-top:1rem;padding-bottom:1rem",
  "py-6": "padding-top:1.5rem;padding-bottom:1.5rem",
  "py-10": "padding-top:2.5rem;padding-bottom:2.5rem",
  "pl-5": "padding-left:1.25rem",
  "pl-3": "padding-left:0.75rem",
  "pb-1.5": "padding-bottom:0.375rem",
  "mt-0.5": "margin-top:0.125rem",
  "mt-2": "margin-top:0.5rem",
  "mt-3": "margin-top:0.75rem",
  "mt-4": "margin-top:1rem",
  "mt-5": "margin-top:1.25rem",
  "mt-6": "margin-top:1.5rem",
  "mt-8": "margin-top:2rem",
  "mb-2": "margin-bottom:0.5rem",
  "mb-3": "margin-bottom:0.75rem",
  "mb-4": "margin-bottom:1rem",
  "my-3": "margin-top:0.75rem;margin-bottom:0.75rem",
  "my-4": "margin-top:1rem;margin-bottom:1rem",
  "my-6": "margin-top:1.5rem;margin-bottom:1.5rem",
  "ml-auto": "margin-left:auto",
  // type
  "font-mono": "font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace",
  "font-sans": "font-family:ui-sans-serif,system-ui,-apple-system,'Segoe UI',Roboto,sans-serif",
  "font-semibold": "font-weight:600",
  "font-bold": "font-weight:700",
  "uppercase": "text-transform:uppercase",
  "tracking-tight": "letter-spacing:-0.015em",
  "tracking-wide": "letter-spacing:0.02em",
  "tracking-widest": "letter-spacing:0.18em",
  "underline": "text-decoration:underline",
  "underline-offset-2": "text-underline-offset:2px",
  "antialiased": "-webkit-font-smoothing:antialiased",
  "text-left": "text-align:left",
  "text-center": "text-align:center",
  "align-top": "vertical-align:top",
  "leading-snug": "line-height:1.35",
  "leading-relaxed": "line-height:1.7",
  "text-[11px]": "font-size:11px;line-height:1.4",
  "text-[13px]": "font-size:13px;line-height:1.6",
  "text-[15px]": "font-size:15px",
  "text-[0.85em]": "font-size:0.85em",
  "text-xs": "font-size:0.75rem;line-height:1.5",
  "text-sm": "font-size:0.875rem;line-height:1.5",
  "text-base": "font-size:1rem;line-height:1.5",
  "text-lg": "font-size:1.125rem;line-height:1.4",
  "text-2xl": "font-size:1.5rem;line-height:1.3",
  "text-3xl": "font-size:1.875rem;line-height:1.25",
  "text-5xl": "font-size:3rem;line-height:1.1",
  "line-clamp-2": "display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden",
  // color
  "--": "background-var:space",
  "bg-neutral-950": "background-color:#0a0a0a",
  "bg-neutral-900": "background-color:#171717",
  "bg-neutral-900/40": "background-color:rgba(23,23,23,.4)",
  "bg-neutral-900/95": "background-color:rgba(23,23,23,.95)",
  "bg-neutral-950/80": "background-color:rgba(10,10,10,.8)",
  "bg-neutral-950/95": "background-color:rgba(10,10,10,.95)",
  "bg-neutral-800": "background-color:#262626",
  "bg-amber-500/10": "background-color:rgba(245,158,11,.1)",
  "bg-amber-500/15": "background-color:rgba(245,158,11,.15)",
  "bg-amber-500/25": "background-color:rgba(245,158,11,.25)",
  "text-neutral-50": "color:#fafafa",
  "text-neutral-100": "color:#f5f5f5",
  "text-neutral-200": "color:#e5e5e5",
  "text-neutral-300": "color:#d4d4d4",
  "text-neutral-400": "color:#a3a3a3",
  "text-neutral-500": "color:#737373",
  "text-neutral-600": "color:#525252",
  "text-neutral-700": "color:#404040",
  "text-neutral-800": "color:#262626",
  "text-amber-300": "color:#fcd34d",
  "text-amber-400": "color:#fbbf24",
  "text-amber-500/80": "color:rgba(245,158,11,.8)",
  "text-sky-400": "color:#38bdf8",
  "text-sky-300": "color:#7dd3fc",
  "border-neutral-800": "border-color:#262626",
  "border-neutral-700": "border-color:#404040",
  "border-r": "border-right:1px solid #262626",
  "border-b": "border-bottom:1px solid #262626",
  "border-l-2": "border-left:2px solid",
  "border": "border:1px solid #262626",
  "border-collapse": "border-collapse:collapse",
  "border-amber-500/60": "border-color:rgba(245,158,11,.6)",
  "border-amber-500/30": "border-color:rgba(245,158,11,.3)",
  "ring-1": "box-shadow:0 0 0 1px rgba(245,158,11,.3)",
  "backdrop-blur": "backdrop-filter:blur(8px)",
  "rounded": "border-radius:0.25rem",
  "rounded-lg": "border-radius:0.5rem",
  "rounded-xl": "border-radius:0.75rem",
  "transition": "transition:background-color .15s,color .15s,border-color .15s",
  "cursor-pointer": "cursor:pointer",
  // responsive
  "sm:grid-cols-2": "display:grid",
  "lg:flex": "display:flex",
  "lg:hidden": "display:none",
  "lg:pl-72": "padding-left:18rem",
  "lg:px-8": "padding-left:2rem;padding-right:2rem",
  "xl:block": "display:block",
};

const HOT: Record<string, string> = {
  "hover:bg-neutral-900": ".hover\\:bg-neutral-900:hover{background-color:#171717}",
  "hover:bg-neutral-800": ".hover\\:bg-neutral-800:hover{background-color:#262626}",
  "hover:text-neutral-200": ".hover\\:text-neutral-200:hover{color:#e5e5e5}",
  "hover:text-neutral-300": ".hover\\:text-neutral-300:hover{color:#d4d4d4}",
  "hover:text-neutral-500": ".hover\\:text-neutral-500:hover{color:#737373}",
  "hover:text-sky-400": ".hover\\:text-sky-400:hover{color:#38bdf8}",
  "hover:text-sky-300": ".hover\\:text-sky-300:hover{color:#7dd3fc}",
  "hover:text-amber-300": ".hover\\:text-amber-300:hover{color:#fcd34d}",
  "hover:border-amber-500/40": ".hover\\:border-amber-500\\/40:hover{border-color:rgba(245,158,11,.4)}",
  "hover:bg-amber-500/25": ".hover\\:bg-amber-500\\/25:hover{background-color:rgba(245,158,11,.25)}",
  "group-hover:text-neutral-500": ".group:hover .group-hover\\:text-neutral-500{color:#737373}",
  "group-hover:text-amber-300": ".group:hover .group-hover\\:text-amber-300{color:#fcd34d}",
};

function cssFor(html: string): string {
  const seen = new Set<string>();
  for (const m of html.matchAll(/class="([^"]*)"/g)) {
    for (const c of m[1].split(/\s+/)) if (c) seen.add(c);
  }
  const rules: string[] = [];
  for (const cls of seen) {
    if (cls.startsWith("space-y-")) {
      // Tailwind's space-y-* = margin-top on every child except the first
      const size = RULES[`space-y-${cls.slice(8)} > * + *`];
      if (size) rules.push(`.${cssEscape(cls)} > * + *{${size}}`);
      continue;
    }
    const decl = RULES[cls];
    if (decl) {
      rules.push(`.${cssEscape(cls)}{${decl}}`);
    } else if (HOT[cls]) {
      rules.push(HOT[cls]);
    }
  }
  // responsive overrides
  const media: string[] = [];
  if (seen.has("sm:grid-cols-2")) {
    media.push("@media(min-width:640px){.sm\\:grid-cols-2{grid-template-columns:repeat(2,minmax(0,1fr))}}");
  }
  if (seen.has("lg:flex")) media.push("@media(min-width:1024px){.lg\\:flex{display:flex}}");
  if (seen.has("lg:hidden")) media.push("@media(min-width:1024px){.lg\\:hidden{display:none}}");
  if (seen.has("lg:pl-72")) media.push("@media(min-width:1024px){.lg\\:pl-72{padding-left:18rem}}");
  if (seen.has("lg:px-8")) media.push("@media(min-width:1024px){.lg\\:px-8{padding-left:2rem;padding-right:2rem}}");
  if (seen.has("xl:block")) media.push("@media(min-width:1280px){.xl\\:block{display:block}}");
  for (const cls of seen) {
    if (cls.startsWith("sm:") || cls.startsWith("lg:") || cls.startsWith("xl:")) {
      // already handled above
      continue;
    }
  }

  const base = `
*{box-sizing:border-box}
html,body{margin:0;padding:0}
body{background:#0a0a0a;color:#e5e5e5;font-family:ui-sans-serif,system-ui,-apple-system,'Segoe UI',Roboto,sans-serif;line-height:1.6}
a{color:inherit;text-decoration:none}
h1,h2,h3,h4{margin:0;font-weight:600}
p{margin:0}
ul,ol{margin:0}
pre{margin:0;font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
code{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
table{width:100%}
::-webkit-scrollbar{width:10px;height:10px}
::-webkit-scrollbar-thumb{background:#262626;border-radius:6px}
::-webkit-scrollbar-track{background:transparent}
`;

  return base + rules.join("\n") + "\n" + media.join("\n");
}

function cssEscape(cls: string): string {
  return cls.replace(/[^a-zA-Z0-9_-]/g, (ch) => `\\${ch}`);
}

/** Small progressive-enhancement script: copy buttons + sidebar active link. */
const CLIENT_JS = `
document.addEventListener('click', (e) => {
  const btn = e.target.closest('[data-copy]');
  if (!btn) return;
  const pre = btn.closest('div').parentElement.querySelector('pre code');
  if (!pre) return;
  navigator.clipboard.writeText(pre.textContent || '').then(() => {
    btn.textContent = 'copied';
    setTimeout(() => (btn.textContent = 'copy'), 1200);
  });
});
`;

// ---------------------------------------------------------------- server

const escapeHtml = (s: string): string =>
  s.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");

const handler = async (req: Request): Promise<Response> => {
  const url = new URL(req.url);
  const docs = await loadDocs();
  const path = url.pathname;

  if (path === "/" || path === "/index.html") {
    const page = indexPage(docs);
    return new Response(page.replace("/*__CSS__*/", cssFor(page)), {
      headers: { "content-type": "text/html; charset=utf-8" },
    });
  }

  if (path.startsWith("/d/")) {
    const slug = decodeURIComponent(path.slice(3));
    const doc = docs.find((d) => d.slug === slug);
    if (!doc) return new Response(notFound(), { status: 404, headers: { "content-type": "text/html; charset=utf-8" } });
    let page = docPage(docs, doc);
    page = page.replace("/*__CSS__*/", cssFor(page)).replace("/*__JS__*/", CLIENT_JS);
    return new Response(page, { headers: { "content-type": "text/html; charset=utf-8" } });
  }

  if (path.startsWith("/raw/")) {
    const slug = decodeURIComponent(path.slice(5));
    const doc = docs.find((d) => d.slug === slug);
    if (!doc) return new Response("not found", { status: 404 });
    return new Response(doc.body, { headers: { "content-type": "text/markdown; charset=utf-8" } });
  }

  if (path === "/api/docs") {
    return Response.json(
      docs.map((d) => ({ slug: d.slug, file: d.file, title: d.title, preview: d.preview, headings: d.headings })),
    );
  }

  return new Response(notFound(), { status: 404, headers: { "content-type": "text/html; charset=utf-8" } });
};

try {
  Deno.serve({ port: PORT, hostname: HOST }, handler);
  console.log(`LarpRust notebook → http://${HOST}:${PORT}  (${NOTEBOOK_DIR})`);
} catch (e) {
  if (e instanceof Deno.errors.AddrInUse) {
    console.error(
      `\nPort ${PORT} sudah dipakai proses lain (mungkin server notebook ini masih jalan di background).\n` +
        `Cara cepat di PowerShell:\n` +
        `  Get-NetTCPConnection -LocalPort ${PORT} -State Listen | ForEach-Object { Stop-Process -Id $_.OwningProcess -Force }\n` +
        `Atau jalankan di port lain:\n` +
        `  $env:PORT="8787"; deno task start   # ganti 8787 ke port lain\n`,
    );
    Deno.exit(1);
  }
  throw e;
}
