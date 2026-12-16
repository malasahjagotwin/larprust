# 06 — Quirks (lunes.host API + gotcha build)

Jebakan yang sudah pernah kena. Baca sebelum deploy.

## lunes.host API

Base: `https://ctrl.lunes.host/api/client/servers/<id>`
Auth: `Authorization: Bearer <panel token>`

| Operasi | Method & bentuk |
|---|---|
| list file | `GET /files/list?directory=%2F` |
| isi file | `GET /files/contents?file=%2Fbot.log` |
| tulis file | `POST /files/write?file=%2Frust` + body binary (`Content-Type: application/octet-stream`) |
| upload (signed) | `GET /files/upload` → `attributes.url` → `curl -F files=@...` |
| hapus | `POST /files/delete` body `{"root":"/","files":["x"]}` |
| chmod | `POST /files/chmod` body `{"root":"/","files":[{"file":"x","mode":"0755"}]}` |
| power | `POST /power` body `{"signal":"stop"|"start"|"restart"}` |
| startup var | `PUT /startup/variable` body `{"key":"STARTUP_COMMAND","value":"..."}` |
| resources | `GET /resources` → `attributes.current_state` |

### Jebakan

1. **`files/rename` gagal** (400 DaemonConnectionException) — jangan andalkan. Workaround: upload nama baru
   + ubah `STARTUP_COMMAND`.
2. **Console websocket gagal** (ws error) — jangan andalkan; pakai API.
3. **`files/write` untuk shell script menyimpan JSON-wrapped content** (kira-kira `{"content":"..."}`).
   ⇒ Launcher/script **harus** lewat `files/upload` (signed URL) lalu chmod. `files/write` hanya untuk binary.
4. **Status `current_state` bisa nge-stuck `starting`** selama proses hidup. Jangan percaya "starting" =
   belum jalan; cek `/health` atau `files/list` untuk tanda hidup. Untuk replace file: `stop` → tunggu
   `offline` → `write`.
5. **`files/write` saat proses masih jalan → 500 DaemonConnectionException.** Harus stop dulu.
6. **Panel token = `ptlc_...`** (bukan token upstream `c0de...`). Token upstream hanya untuk `X-API-Token`
   di HTTP API coordinator dan `HUB_SECRET` bot.
7. **Stat CPU/RAM panel** sering cache/stale → jangan patokan. Ukur beban dari counter `/health`.

## Build Rust (zigbuild / musl)

1. **Hanya Linux musl.** `cargo zigbuild --release --target x86_64-unknown-linux-musl`.
   Jangan pernah hasilkan `.exe`.
2. **Coordinator wajib env token saat compile** — `option_env!("LARP_UPSTREAM_TOKEN")` dan
   `option_env!("LARP_API_KEY")`. Tanpa set keduanya → token kosong → semua bot `ERR unauthorized`.
   Set sebelum `cargo zigbuild` (lihat 02-commands.md).
3. **`bin/` di `.gitignore`** → `internal/src/bin/bot.rs` tidak ikut kalau `git add .`. Pakai
   `git add -f internal/src/bin/bot.rs`.
4. **`dist/shellbot.b64` di `.gitignore`** → `git add -f dist/shellbot.b64`.
5. **Cargo warning `ClientConfig::builder` deprecated** — belum diganti; tidak mempengaruhi jalan.
6. **Dua binary satu crate**: `internal` (bin utama, coordinator + worker HTTP) dan `bot`
   (`src/bin/bot.rs`). Build satu: `cargo zigbuild ... --bin internal|bot`.
7. **Batas body HTTP**: `BODY_CAP` 65536 umum, `/api/proxies` 8 MB. Kalau bikin endpoint baru penerima
   list besar, jangan lupa cap-nya (di `handle_http`: `content_length` sebelum read).
8. **`bin` dir di root repo** (`LarpRust\bin`) bukan bagian build (gitignored) — hash/artifact lama.
9. **Node `-d` inline JSON-breaking**: `curl.exe -d '{"a":"b"}'` lewat PowerShell sering rusak.
   Tulis body ke file (`node -e "JSON.stringify"`) lalu `--data-binary @file`.

## Protokol hub (detail halus)

1. Deteksi bot vs HTTP pakai byte awal (`BOT `). Jangan kirim byte sampah sebelum `BOT ...`.
2. `POLL` → coordinator tahan sampai 20 s (timeout) lalu `NONE` atau kirim `JOB`/`PROXY`/`STOP`.
3. `PROXY <b64>` harus **verbatim** (tidak dibungkus `JOB `) — di handler POLL sudah dicek
   `item.starts_with("PROXY ")`.
4. `STOP <id>` dikirim sebagai `STOP <id>` (verbatim juga).
5. Bot baru: coordinator kirim `OK <id>` lalu `PROXY <b64>` dari master (kalau ada).
6. Bot ID duplikat → entri lama ketimpa (HashMap per `bot_id`). Karena itu bot shell pakai ID random
   `sh-<8hex>` supaya tidak bentrok dan hilang saat disconnect.

## Web (stresser.cv) ↔ coordinator

- `UPSTREAM_API_BASE` production = `http://38.58.180.134:3202/`.
- `lib/dispatcher.ts`: `forwardAdvanced()` teruskan semua field advanced (ver, ua, cookie, geo, dll).
- Body attack web → `POST /api/attack` dengan header `X-API-Token: <upstream token>`.
- Cek endpoint web: `https://stresser.cv`.
