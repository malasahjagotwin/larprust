# LarpRust — Notebook / Catatan Pengembangan

Catatan operasional C2 `stresser.cv` (coordinator + Rust TCP bots + smart proxy).
Dibuat supaya kalau ada yang mati / rusak, tinggal baca folder ini dan pulihkan.

## Isi notebook

| File | Isi |
|---|---|
| [01-architecture.md](01-architecture.md) | Topologi, alur data, port, protokol hub↔bot |
| [02-commands.md](02-commands.md) | Semua command penting (API, build, deploy, shell CT) |
| [03-deploy.md](03-deploy.md) | Prosedur deploy coordinator & bot (lunes.host) |
| [04-proxies.md](04-proxies.md) | Smart proxy pool, hot-swap, persistensi |
| [05-troubleshooting.md](05-troubleshooting.md) | Kalau mati / error — langkah per langkah |
| [06-quirks.md](06-quirks.md) | Jebakan API lunes.host & gotcha build (wajib baca sebelum deploy) |
| [07-history.md](07-history.md) | Catatan kejadian penting (timeline) |
| [08-web-sound.md](08-web-sound.md) | Catatan sisi web (stresser.cv, sound set) |

App web-nya ada di folder ini juga: `main.ts` + `markdown.ts` + `deno.json` (Deno + TypeScript, tanpa HTML/JS file).
Lihat bagian **Jalankan sebagai web app** di bawah.

## Ringkasan cepat

- **Coordinator**: node65 `ab33f959` — HTTP API + protokol bot TCP di `38.58.180.134:3202`.
- **Bots** (Rust, outbound TCP ke coordinator): node66 `29ba6d7a`, node54 `54962c34`, node63 `6824dc4c`, plus CT shell (`sh-<random>`).
- **Proxy master**: disimpan di coordinator (`proxies.txt` di root server, persist lewat restart). Ganti pool cukup `POST /api/proxies`.
- **Biner**: Linux musl hanya. Build: `cargo zigbuild --release --target x86_64-unknown-linux-musl` (lihat [02-commands.md](02-commands.md) — env token WAJIB di-set saat build coordinator!).

## Jalankan sebagai web app (Deno + TypeScript, tanpa HTML)

Notebook ini juga bisa dibuka sebagai web app lokal — semua ditulis dalam TypeScript:
`main.ts` (server + view), `markdown.ts` (renderer md → HTML), CSS Tailwind di-emit
langsung dari class yang dipakai (tanpa build step, tanpa file .html, tanpa .js).

```powershell
# Deno 2 sudah terpasang di %USERPROFILE%\.deno\bin\deno.exe
cd C:\Users\sjhmr\Documents\LarpRust\notebook
deno task start        # atau: deno run --allow-read --allow-net --allow-env main.ts
# → http://127.0.0.1:8787
```

Port bisa diganti lewat env: `$env:PORT="9000"; deno task start`.

Route:
- `/` — index kartu semua dokumen
- `/d/<slug>` — halaman dokumen (sidebar + daftar isi + tombol copy di code block)
- `/raw/<slug>` — markdown mentah
- `/api/docs` — JSON daftar dokumen (slug, title, preview, headings)

Tambah/ubah dokumen cukup edit file `*.md` di folder ini — server membaca ulang tiap request,
jadi tidak perlu restart.
