


# ArvMusic — YouTube Music Desktop (Rust + Tauri v2)

Aplikasi pemutar musik desktop **standalone** berbasis **Rust + Tauri v2** untuk Windows 10 dan Windows 11. Cukup pasang atau jalankan file `.exe` pada PC yang terhubung internet — tanpa PHP, tanpa Node.js pada saat runtime, dan tanpa server LAN.

---

## Fitur Utama

- **Cari & Tempel Tautan YouTube / YouTube Music**: Cari berdasarkan judul lagu, artis, video, playlist, penggalan **lirik lagu**, atau tempel langsung URL YouTube, Shorts, maupun Playlist.
- **Explore YouTube Music**: Jelajahi rekomendasi, charts, dan mood langsung dari YouTube Music.
- **Antrean Prioritas & Drag-and-Drop**: Putar langsung, antrekan, naikkan ke urutan berikutnya, atau ubah urutan antrean secara visual maupun dengan tombol panah keyboard.
- **Auto-Radio YouTube Music**: Saat antrean habis, otomatis memutar lagu terkait (*Same Vibe*, *Pilihan Terakhir*, *Fokus Artis*, atau *Kunci ke Lagu Aktif*) dengan filter anti-duplikat dan anti-noise.
- **Auto-Fallback Embed**: Jika video diblokir untuk embed (`Error 101/150/153`), aplikasi otomatis mencari versi video atau lirik alternatif yang dapat diputar.
- **Lirik Sing-Along Layar Penuh**: Lirik tersinkronisasi (LRCLIB) dan YouTube Music lyrics, dilengkapi pengatur offset `±0.5s`, klik baris untuk lompat waktu, pengaturan ukuran font `Aa`, serta pencarian sumber lirik manual.
- **Mode Video Fleksibel & System Tray**: Beralih antara tampilan Video Mini, Video Besar, atau Mode Audio Saja tanpa memutus pemutaran, lengkap dengan ikon System Tray Windows.
- **Blokir Lagu (Blacklist)**: Blokir lagu tertentu agar tidak muncul kembali di antrean maupun Auto-Radio.
- **Recap & Ekspor Story PNG (1080×1920)**: Statistik pemutaran bulanan dan sepanjang waktu, Wrapped Story interaktif, serta ekspor kartu Recap dalam format PNG.

### Pintasan Keyboard

| Pintasan | Fungsi |
| :--- | :--- |
| `Space` | Play / Pause |
| `Esc` atau `M` | Mute / Unmute cepat |
| `Ctrl + ←` / `Ctrl + →` | Lagu sebelumnya / berikutnya |

---

## Instalasi (Pengguna Akhir)

1. Unduh installer Windows (`ArvMusic_0.1.0_x64-setup.exe`) dari halaman **Releases**, lalu jalankan pada Windows 10 atau Windows 11 (tidak membutuhkan hak Administrator).
2. Pastikan PC terhubung ke internet, lalu buka **ArvMusic** dari Start Menu atau Desktop.
3. Database lokal disimpan otomatis di `%LOCALAPPDATA%\com.arvmusic.app\arvmusic.sqlite`.

---

## Build dari Source

### Prasyarat

- **Rust** (`x86_64-pc-windows-msvc` beserta Visual Studio C++ Build Tools)
- **Node.js 20+** & **npm** (hanya dibutuhkan untuk `@tauri-apps/cli` saat proses build)
- **WebView2 Runtime** (tersedia bawaan di Windows 11, dan diunduh otomatis oleh installer pada Windows 10)

### Perintah Pengembangan & Build

```powershell
npm install
npm run dev      # Menjalankan mode development
npm run build    # Menghasilkan arvmusic.exe dan installer NSIS di src-tauri/target/release/bundle/nsis/

```

### Menjalankan Unit Test

```powershell
cd src-tauri
cargo test

```

```



