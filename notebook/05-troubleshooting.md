# 05 — Troubleshooting

Urutan cepat kalau ada yang mati. Mulai dari atas.

## 1. `/health` tidak jawab

```bash
curl -s http://38.58.180.134:3202/health
```

Kalau timeout / connection refused:
1. Panel `ab33f959` → cek state (`resources` endpoint / halaman server).
2. Kalau `offline` → `power start`.
3. Kalau `running` tapi tetap tidak jawab → lihat apakah binary rusak: stop, upload ulang
   (`deploy_coord_v3.ps1`), start.

## 2. Coordinator hidup, tapi `/api/bots` kosong / count 0

Bot tidak connect. Cek:
1. `GET /api/bots?key=...` → `count`.
2. Baca `bot.log` di server bot:

```powershell
$tok="ptlc_39PUY5LjNXE58MWQt3dE2IetY4ObQAmJbmnthiFSb5q"
curl.exe -s -H "Authorization: Bearer $tok" -H "Accept: application/json" \
  "https://ctrl.lunes.host/api/client/servers/29ba6d7a/files/contents?file=%2Fbot.log" | Select-Object -Last 8
```

3. Kalau log penuh `hub auth failed: ERR unauthorized` →
   **token di binary coordinator kosong**. Rebuild coordinator dengan:
   ```powershell
   $env:LARP_UPSTREAM_TOKEN = "c0de02b9e9c31166c5d93479606d00dbb923e28a64c3b533554d9e6f35713788"
   $env:LARP_API_KEY        = "l7-b9edeb12cb7beeab"
   cargo zigbuild --release --target x86_64-unknown-linux-musl --bin internal
   ```
   lalu deploy ulang. (Ini pernah kejadian — coordinator baru nolak semua bot.)

4. Kalau log penuh `hub error: Connection refused` → coordinator belum jalan / port salah.
5. Bot reconnect tiap 3 detik; setelah coordinator start, tunggu 10–20 detik.

## 3. Bot online tapi job tidak jalan

- Cek `POST /api/attack` → respons `{"status":"ok","forwarded":[...]}`.
- Cek `bot.log` ada `job <id> -> host t=..s c=.. r=.. conns=.. streams=.. ver=2` dan
  `job <id> done ok=.. err=..`.
- Kalau tidak ada baris job → job tidak masuk antrian bot (cek `bots_count`, `forwarded` kosong).
- Kalau `ok=0 err=...` semua → proxy pool jelek / target menolak. Cek `/api/proxies` count.

## 4. `/api/proxies` count 0 setelah restart

- Berarti `proxies.txt` tidak ada / kosong di root server coordinator.
- Push ulang: `curl -X POST --data-binary @proxi.txt .../api/proxies?key=...`
- Cek file: `files/list?directory=%2F` → `proxies.txt` harus ada (~376 KB untuk 13826 proxy).

## 5. `/api/proxies` count kecil (mis. 2422, bukan 13826)

- Body terpotong (cap lama 65536). Pastikan binary coordinator yang terpasang sudah versi cap 8 MB.
- Cek: binary harus ≥ 1,713,760 B (build terbaru ~1,715,376 B).

## 6. Deploy gagal `500 DaemonConnectionException` saat `files/write`

- Server masih `running` / proses masih pegang file. `stop` dulu, tunggu state `offline` (±8–12 s),
  baru upload.

## 7. `files/write` untuk launcher/script → isi rusak

- `files/write` JSON-wraps content untuk shell script. Jangan dipakai untuk launcher.
- Launcher: `files/upload` (signed URL) → `curl -F files=@...`, lalu chmod 0755.

## 8. Bot shell tidak muncul di `/api/bots`

- Pastikan `run.sh` dijalankan tanpa argumen → ID random `sh-<8hex>`.
- `tail -5 bot.log` harus ada `hub connected as sh-xxxxxxxx (ID)`.
- Kalau ada `hub auth failed` → token bot salah / coordinator beda binary.
- Bot yang disconnect → entri langsung hilang (sweep 90 s + bot reconnect bikin entri baru).

## 9. RAM bocor (pernah)

- Fix: timeout job (`tokio::time::timeout`) + `sweep_dead_bots()` (buang bot `last_seen` > 90 s).
- Kalau RAM naik terus: cek jumlah job aktif (`/health` → `active_jobs`), cek apakah ada bot hantu.
- `DELETE /api/nodes` untuk kosongkan worker list kalau ada worker HTTP nyangkut.

## 10. `ver=2` tidak benar-benar HTTP/2

- `ver=2` → TLS ALPN `h2` + `h2::client::handshake` (crate `h2`).
- Log job harus `ver=2` + `streams=16`.
- Kalau `ver=2` tapi target lihat HTTP/1.1 → target/proxy tidak support h2 (proxy SOCKS tetap terowong
  TLS end-to-end, jadi h2 tetap h2; yang gagal biasanya proxy mati → `err`).

## 11. Cek cepat semua

```bash
curl -s http://38.58.180.134:3202/health
curl -s "http://38.58.180.134:3202/api/bots?key=l7-b9edeb12cb7beeab"
curl -s "http://38.58.180.134:3202/api/proxies?key=l7-b9edeb12cb7beeab"
```
