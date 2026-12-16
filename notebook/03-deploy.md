# 03 — Deploy

## Alur deploy coordinator (node65 / ab33f959)

1. Build dengan token (lihat [02-commands.md](02-commands.md#2-build-biner-linux-musl-jangan-exe)).
2. Verifikasi string token ada di binary.
3. `stop` server lewat API panel → tunggu ±8 detik sampai state `offline`.
4. `files/write?file=%2Frust` (content-type `application/octet-stream`).
5. `files/chmod` `{"root":"/","files":[{"file":"rust","mode":"0755"}]}`.
6. `start` → tunggu ±15–20 detik.
7. Cek `/health` (`bots` harus > 0 setelah bot reconnect, ±10–20 s), `/api/proxies` (`count` = jumlah master
   yang diload dari `proxies.txt`).

> Startup coordinator: `./rust https://dkey.my.id/ 84000 proxi.txt --status` — file yang dijalankan adalah
> `/rust` (bukan `/internal`). `/internal` di server itu binary lama sisa, tidak dipakai.

## Alur deploy bot (node66 / node54 / node63)

Launcher `/upload___RUST_LAUNCHER_9f3a__.txt` isinya kira-kira:

```
BOT_ID=<id>  BOT_GEO=ID  SLOT_FACTOR=32  MAX_CONNS=384  H2_STREAMS=16  MAX_REQS_PER_PROXY=6
exec ./bot >> bot.log 2>&1
```

Jadi deploy bot = replace `/bot` saja:

1. `stop` → 4 s
2. `files/write?file=%2Fbot` (octet-stream)
3. `chmod 0755`
4. `start`

Script: `%TEMP%\opencode\deploy_bots_v2.ps1`.

## Bot shell (CT Proxmox, user paste manual)

Lihat command di [02-commands.md](02-commands.md#bot-shell-ct-proxmox-tanpa-akses-panel).
Tidak perlu `proxi.txt` lokal — bot langsung dapat list dari hub saat connect.

## Cek setelah deploy

```bash
curl -s http://38.58.180.134:3202/health
curl -s "http://38.58.180.134:3202/api/bots?key=l7-b9edeb12cb7beeab"
curl -s "http://38.58.180.134:3202/api/proxies?key=l7-b9edeb12cb7beeab"
```

Yang diharapkan:
- `/health` → `"status":"ok","role":"coordinator","bots":N`
- `/api/bots` → list `id` + `geo` + `idle_ms` (idle naik-turun wajar)
- `/api/proxies` → `count` = jumlah proxy master (kalau 0 → belum pernah push / `proxies.txt` hilang)

## Rollback cepat

Kalau coordinator baru rusak: binary lama masih bisa diambil dari server lain? Tidak ada backup otomatis.
Cara aman: sebelum replace, `files/contents?file=%2Frust` → simpan lokal (`coord_rust_<tanggal>.bin`), lalu
kalau rusak tinggal `files/write` balik file lama itu.

## Catatan deploy penting

- **Jangan** deploy saat coordinator sedang `starting` (status panel nge-stuck `starting` selama proses hidup).
  Untuk replace file: `stop` dulu → state `offline` → baru `write`.
- `files/write` untuk shell script menyimpan JSON-wrapped content (rusak). Launcher di-upload pakai
  `files/upload` (signed URL) lalu di-chmod. Jangan pakai `files/write` untuk script.
- `files/rename` dan console websocket panel gagal (400 / ws error) — jangan diandalkan.
- Setelah restart coordinator: `proxy_master` diload dari `proxies.txt` → tidak perlu push ulang.
