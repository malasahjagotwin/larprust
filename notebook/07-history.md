# 07 — History (timeline)

Catatan kejadian penting, urut waktu. Kalau ada regresi, cek di sini siapa/apa yang terakhir mengubah.

## 2026-12-15 — Setup awal

- Coordinator `ab33f959` (38.58.180.134:3202) + 2 worker HTTP `29ba6d7a`, `54962c34` jalan dengan
  binary `internal` yang sama (coordinator dikenali dari `COORDINATOR_PORT` 3202).
- `POST /api/attack`, `GET /api/nodes`, `/api/geo`, `POST /api/stop/<id>`, `/health` aktif.
- Web (stresser-web) `lib/dispatcher.ts` di-patch meneruskan `concurrent` + `ratelimit` (PR #101).
- Advanced options (ver, httpmethod, ua, cookie, geo, dll) diimplementasi di `internal/src/main.rs`.
- `ver=2` → HTTP/2 asli via crate `h2`; `ver=1` → HTTP/1.1.
- Power per slot: `SLOT_FACTOR=16` koneksi per slot, throughput ~280 req/s (dulu ~41).

## 2026-12-16 — Bot Rust + smart proxy

- Bot JS/Python diganti bot Rust (`internal/src/bin/bot.rs`, bin `bot`).
- Dedicated worker list dikosongkan (`DELETE /api/nodes`) → traffic tidak lewat IP publik.
- RAM leak fix: timeout job + `sweep_dead_bots()` (90 s `last_seen`).
- Smart proxy: `MAX_REQS_PER_PROXY=6`, `Pool::pick_for_request` / `consume`, `PROXY_COOLDOWN_MS=120000`.
- `ver=2` terbukti end-to-end: `c=10 r=400 conns=320 streams=16 ver=2`.
- Test 1 job `ver=2` example.com: node66 ok=205 err=240, node54 ok=247 err=272, node63 ok=189 err=208.

## 2026-12-16 — Hot-swap proxy dari coordinator

- Ditambah: `POST /api/proxies` (replace master), `GET /api/proxies` (count), `PROXY <b64>` di protokol hub,
  `PoolHandle = Arc<RwLock<Arc<Pool>>>` + `Pool::parse()` + `base64_decode()` di bot.
- Bug 1: coordinator baru build tanpa env token → `ERR unauthorized` untuk semua bot → rebuild dengan
  `LARP_UPSTREAM_TOKEN` + `LARP_API_KEY`.
- Bug 2: body HTTP cap 65536 → push 390 KB terpotong (count 2422, bot 2249) → cap 8 MB khusus `/api/proxies`.
- Hasil: push proxi.txt → count 13826 → bot `proxies loaded: 12955 (...) from hub` + `proxy pool updated`.
- Persistensi: `proxies.txt` di root coordinator (376 KB) → `load_proxy_master_from_disk()` saat start →
  setelah restart count tetap 13826 tanpa push ulang.
- Bot shell: `dist/shellbot.b64` (bot + proxi.txt + run.sh) di larprust; `run.sh` → ID random
  `sh-<8hex>` per sesi (commit `a7ac980`).
- Saat ini: 7 bot online (node66, node54, node63, shell-pve lama, 3× `sh-*`).

## Catatan yang belum selesai

- `shell-pve` masih bot Python (idle ~1s) — perlu diganti bot Rust (paste command di CT).
- `shell-frontend` belum reconnect.
- `ver` di response worker masih echo `"ver":"2"` hardcoded (kosmetik).
- `chunksize` diterima tapi belum dipakai (tidak ada request body chunked).
- `protocol` tidak dipakai (scheme dari URL).
