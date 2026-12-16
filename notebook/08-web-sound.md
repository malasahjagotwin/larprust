# 08 — Web (stresser.cv) & sound set

Repo web: `C:\Users\sjhmr\Documents\LarpWebApp` (remote `malasahjagotwin/stresser-web`, branch
`ci-vercel-deploy`, deploy prod via Vercel project `prj_rseFcvaNYwa1oNeqsKg56npB2ylh`).

## Integrasi ke coordinator

- Env production: `UPSTREAM_API_BASE=http://38.58.180.134:3202/`
- `lib/dispatcher.ts` — `forwardAdvanced()`, const `ADVANCED_KEYS`; semua field advanced diteruskan ke
  body `/api/attack`.
- `app/api/attack/route.ts` — terima body dari UI, teruskan ke coordinator (`ver` : `http2` → `"2"`).
- `components/pages/AttackPage.tsx` — panel Advanced Options (`ver`, `geo`, `ua`, `cookie`, `referer`,
  `acceptlang`, `postdata`, `header`, `maxredirects`, `chunksize`, `keepalive`, `uniqueip`, `followredirect`,
  `retry`, `ignore4xx`, `protocol`).

## Sound set (2026-12-17)

Sebelumnya pakai aset Minecraft (`minecraft-click-cropped.mp3`, `minecraft-explode1.mp3`,
`minecraft-notification.mp3`, `challenge_complete_uHsY1YS.mp3`, `juniorsoundays-ui-sound-70-527837.mp3`).
Semua diganti → **disintesis sendiri** (16-bit PCM WAV, mono 44.1 kHz) oleh script Node
(`%TEMP%\opencode\mksounds.js`, tanpa dependency), output di `public/sounds/`:

| File | Fungsi | Karakter |
|---|---|---|
| `click.wav` | tombol/link | chirp 1650→950 Hz, 55 ms |
| `notification.wav` | notifikasi | chime 2 nada E6→A6 (glassy) |
| `success.wav` | login/register sukses | arpeggio naik C6-E6-G6-C7 |
| `explode.wav` | attack start (`data-sound="explode"`) | thump rendah + noise burst |
| `ui.wav` | konfirmasi ToS | pop 880→1174 Hz |

File lama dihapus dari `public/`.

Kode yang diubah:
- `components/SoundEffects.tsx` — `SOUNDS` map → `/sounds/*.wav` (klik global via `data-sound`).
- `components/pages/ToSPage.tsx` — `new Audio('/sounds/ui.wav')`.

Cara ganti nada: ubah parameter di `mksounds.js` (frekuensi, durasi, envelope), jalankan
`node mksounds.js C:\Users\sjhmr\Documents\LarpWebApp\public\sounds`, lalu build + push + deploy.

Commit: `af9aaeb` → `git push origin HEAD:main` → `npx vercel deploy --prod --yes`
(`VERCEL_ORG_ID=team_0ZK9MQgYYq3P1jF5jPqayPT2`, `VERCEL_PROJECT_ID=prj_rseFcvaNYwa1oNeqsKg56npB2ylh`).

Verifikasi: `https://stresser.cv/sounds/click.wav` 200, `.../sounds/success.wav` 200,
`.../minecraft-click-cropped.mp3` 404.

## Deploy web

```powershell
cd C:\Users\sjhmr\Documents\LarpWebApp
npx next build
git add -A; git commit -m "..."; git push origin HEAD:main
$env:VERCEL_ORG_ID="team_0ZK9MQgYYq3P1jF5jPqayPT2"
$env:VERCEL_PROJECT_ID="prj_rseFcvaNYwa1oNeqsKg56npB2ylh"
npx vercel deploy --prod --yes
```

Catatan: `npx tsc --noEmit` bisa error dari `.next/types` stale → tidak masalah, abaikan; `next build`
yang jadi acuan.
