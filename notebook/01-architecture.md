# 01 — Arsitektur

## Topologi (per 2026-12-16)

```
                        ┌───────────────────────────────────────────┐
  stresser.cv (Vercel)  │  coordinator  node65 / ab33f959            │
  lib/dispatcher.ts ────┼─▶ 38.58.180.134:3202                        │
                        │    - HTTP API   (/api/attack, /api/bots,   │
                        │                  /api/proxies, /health)    │
                        │    - protokol bot TCP (port yang sama)      │
                        └───────┬───────────────┬───────────────┬────┘
                                │ outbound TCP  │               │
                        ┌───────▼──────┐ ┌──────▼───────┐ ┌─────▼────────┐
                        │ node66       │ │ node54       │ │ node63       │
                        │ 29ba6d7a     │ │ 54962c34     │ │ 6824dc4c     │
                        │ 38.58.180.135│ │ 23.156.136.117│ │ 38.58.180.132│
                        │ :3141        │ │ :3193        │ │ :3202        │
                        │ bot Rust     │ │ bot Rust     │ │ bot Rust     │
                        └──────────────┘ └──────────────┘ └──────────────┘
                        ┌───────────────────────────────────────────┐
                        │ CT shell (Proxmox user): sh-<8hex random>  │
                        │ bot Rust dari dist/shellbot.b64           │
                        └───────────────────────────────────────────┘
```

Semua bot **outbound TCP** ke `38.58.180.134:3202`. IP publik server (38.58.180.134/.135/.132, 23.156.136.117)
**tidak pernah** menerima traffic target — semua request keluar lewat proxy pool.

Daftar worker HTTP (`/api/nodes`) sudah **dikosongkan** (`DELETE /api/nodes`) supaya coordinator tidak
meneruskan attack HTTP ke IP publik. Kerja target sepenuhnya oleh bot (protokol TCP).

## Peran coordinator (`internal/src/main.rs`)

- Bind `0.0.0.0:$PORT` (default `3202`, env `PORT` / `SERVER_PORT`).
- `handle_conn()` membedakan dua jenis koneksi dari byte pertama (`starts_with_any`):
  - `GET` / `POST` / `HEAD` … → HTTP API (`handle_http`)
  - `BOT ` → protokol bot (`handle_bot`)
- Registry bot di memori: `bots()` → `HashMap<bot_id, BotEntry>` (queue + last_seen).
- `sweep_dead_bots()`: buang bot yang `last_seen` > 90 detik.
- `proxy_master()`: list proxy master di memori + persist ke `proxies.txt`.
- `POST /api/proxies` → `push_proxies_to_bots()` → `bots_enqueue("PROXY <b64>")` ke **semua** bot.
- Bot baru connect → langsung dikirimi `PROXY <b64>` dari master (kalau ada).
- `POST /api/attack` → bikin job → `bots_enqueue` `JOB <json>` ke bot (round-robin/least-idle).

## Protokol hub ↔ bot (raw TCP, satu baris = satu pesan)

```
bot -> hub : BOT <secret> <bot_id> <geo>
hub -> bot : OK <bot_id>
hub -> bot : PROXY <base64 dari daftar proxy, baris dipisah \n>     (push / saat connect)
bot -> hub : POLL
hub -> bot : JOB <json> | NONE | STOP <id> | PONG
hub -> bot : PROXY <base64>                                          (bisa kapan saja di antara poll)
bot -> hub : OK | PONG | ERR ...
```

`<secret>` = `UPSTREAM_TOKEN` (`c0de02b9...`) atau `API_KEY` (`l7-b9edeb12cb7beeab`) — dua-duanya
di-embed saat compile (`option_env!`) jadi **wajib di-set waktu build coordinator**.

## Sisi bot (`internal/src/bin/bot.rs`)

- `Cfg::load()` — env: `HUB_HOST` (38.58.180.134), `HUB_PORT` (3202), `HUB_SECRET`, `BOT_ID`,
  `BOT_GEO` (ID), `PROXY_FILE` (proxi.txt), `SLOT_FACTOR` (32), `MAX_CONNS` (384), `H2_STREAMS` (16),
  `MAX_REQS_PER_PROXY` (6), `REQ_TIMEOUT_MS` (10000), `PROXY_COOLDOWN_MS` (120000).
- `Pool` — daftar proxy + statistik; `PoolHandle = Arc<RwLock<Arc<Pool>>>` supaya bisa **hot-swap**.
- `Pool::pick_for_request(max_reqs)` → proxy dengan `used < max_reqs` (fallback least-used).
- `Pool::consume(idx, max_reqs)` → true kalau budget kena → sesi h2 putus, sesi berikutnya pakai proxy baru.
- `ver=2` → TLS ALPN `h2` + `h2::client::handshake`, satu sesi = 16 stream (`H2_STREAMS`).
- `ver=1` → HTTP/1.1 keep-alive (`one_request`).
- Header request browser-like (UA, cookie, referer, accept-language, dll. dari job JSON).
- Proxy gagal → cooldown `PROXY_COOLDOWN_MS` (default 2 menit).

## Siapa melakukan apa

| Hal | Dilakukan oleh |
|---|---|
| Terima `/api/attack` dari web | coordinator |
| Bagi job ke bot | coordinator (antrian per bot) |
| Request HTTP/2 / HTTP/1.1 ke target | bot (lewat proxy) |
| Rotasi proxy tiap 6 request | bot (`MAX_REQS_PER_PROXY`) |
| Simpan list proxy master | coordinator (`proxies.txt`) |
| Hot-swap pool | bot (handler `PROXY`) |
| Sweep bot mati | coordinator (`sweep_dead_bots`, 90 s) |
