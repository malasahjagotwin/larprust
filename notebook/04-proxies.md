# 04 — Smart Proxy

## Konsep

Bot tidak pernah mengirim seluruh traffic dari 1 IP. Setiap proxy punya **budget**
(`MAX_REQS_PER_PROXY`, default 6): setelah 6 request, proxy itu "dipensiunkan" untuk job
berjalan, dan sesi h2 ditutup lalu diganti proxy lain.

Tujuan: satu IP tidak pernah flooded ke target (jejak lebih tipis, kemungkinan dibanned lebih kecil).

## Env yang mengatur (bot)

| Env | Default | Arti |
|---|---|---|
| `MAX_REQS_PER_PROXY` | `6` | budget request per proxy per job |
| `PROXY_COOLDOWN_MS` | `120000` | kalau proxy gagal, istirahat 2 menit |
| `H2_STREAMS` | `16` | stream per sesi HTTP/2 (1 sesi = 1 TLS = 1 proxy) |
| `MAX_CONNS` | `384` | total koneksi paralel per bot |
| `SLOT_FACTOR` | `32` | koneksi per slot (concurrent) |

Kalau mau lebih ketat (1 IP = 1–2 request), turunkan `MAX_REQS_PER_PROXY` di launcher server
(`upload___RUST_LAUNCHER_9f3a__.txt`) atau di `run.sh` untuk bot shell.

## Alur rotasi (kode)

`internal/src/bin/bot.rs`:

```
Pool::pick_for_request(max_reqs)  → pilih proxy dengan used < max_reqs (fallback: least-used)
Pool::consume(idx, max_reqs)      → true kalau budget tercapai  → sesi h2 break, rotasi
```

Satu sesi h2 = 1 TLS connection lewat 1 proxy, membawa `H2_STREAMS` stream multiplexed.
Setelah budget proxy habis, sesi selesai → sesi berikutnya ambil proxy baru dari pool.

## Proxy pool master (coordinator)

- Disimpan di memori (`proxy_master()`) + **persist ke file** `proxies.txt` di root server coordinator
  (ditulis oleh `push_proxies_to_bots()`).
- Saat coordinator start: `load_proxy_master_from_disk()` membaca `proxies.txt` → langsung tersedia
  (terbukti: after restart `/api/proxies` = 13826 tanpa push ulang).
- Bot yang baru connect langsung dikirimi `PROXY <b64>` dari master.
- `POST /api/proxies` → simpan master + broadcast `PROXY <b64>` ke semua bot.

## Ganti pool (tanpa buka PVE / shell)

```bash
curl -s -X POST --data-binary @proxi_baru.txt \
  "http://38.58.180.134:3202/api/proxies?key=l7-b9edeb12cb7beeab"
# {"status":"ok","success":true,"count":13826,"pushed_to":4}
```

Format file: 1 proxy per baris, sama seperti `proxi.txt`:
- `socks5://host:port`
- `http://host:port`
- `user:pass@host:port`
- `#` = komentar (diabaikan)

Validasi cepat:
```bash
curl -s "http://38.58.180.134:3202/api/proxies?key=l7-b9edeb12cb7beeab"
# {"status":"ok","count":13826}
```

## Hot-swap di bot

Bot menerima baris protokol hub:

```
PROXY <base64 dari list proxy>
```

Lalu `handle_line()`:

```rust
match base64_decode(rest.trim()) {
    Some(raw) => {
        let txt = String::from_utf8_lossy(&raw);
        let np = Pool::parse(&txt, cfg.cooldown_ms, "hub");
        // swap: *pool.write() = Arc::new(np)
        logln!("proxy pool updated from hub: {} proxies", n);
    }
    ...
}
```

- `PoolHandle = Arc<RwLock<Arc<Pool>>>` — swap di bawah lock, O(1).
- Session h2 yang sedang jalan pakai **snapshot** (`pool_snapshot`) sampai selesai.
- Request baru langsung pakai pool baru.
- Tidak ada restart, tidak ada koneksi putus.

## Jebakan yang pernah kejadian

1. **Body HTTP di-cap 65536 byte** → `POST /api/proxies` dulu cuma menerima ~64 KB dari 390 KB proxi.txt,
   hasilnya count 2422 / bot 2249. Fix: cap khusus `/api/proxies` = 8 MB
   (`raw_target.starts_with("/api/proxies")` di `handle_http`).
2. **Base64 `=` padding** — decoder `base64_decode()` berhenti di `=`. Padding hanya ada di akhir, jadi aman
   (jumlah proxy utuh 12955).
3. **Bot baru connect dapat `PROXY` sebelum `POLL`** — di `handle_bot()` coordinator langsung kirim
   `PROXY <b64>` setelah `OK <bot_id>`.
4. **`PROXY` lewat antrian `POLL`** — di handler `POLL`, item yang mulai dengan `PROXY ` dikirim **verbatim**
   (tidak dibungkus `JOB `).

## Batas & catatan

- `proxi.txt` lokal di tiap server masih ada sebagai fallback (kalau hub tidak mengirim `PROXY`).
- Bot shell (`sh-<random>`) juga dapat pool dari hub, sama seperti node*.
- Bot Python (`sbot.py`, kalau masih ada) tidak punya handler `PROXY` → **wajib** diganti bot Rust
  supaya ikut smart proxy.
