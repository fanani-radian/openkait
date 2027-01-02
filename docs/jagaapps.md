# JagaApps di OpenKAIT

## Coba dengan data contoh

1. Dari direktori OpenKAIT, jalankan `cargo run --locked -- --jaga-demo`.
2. Buka URL yang dicetak OpenKAIT. Layar **JagaApps** langsung terbuka dengan outlet **Laundry Demo**.
3. Ketik **ringkasan hari ini**, **cari pelanggan Budi**, dan **buat order**. Demo membuat order Budi untuk 2 kg Cuci kering.
4. Ketik **hapus order**. Ini mengajukan pembatalan order contoh JL-001. Ketik **cari order JL-001** untuk melihat statusnya sebelum mengambil keputusan.
5. Pilih **Tolak** pada kartu. JL-001 tetap aktif. Ketik **hapus order** lagi dan pilih **Setujui**. Cari JL-001 untuk melihat status **dibatalkan**. Bagian **Riwayat aksi agent** menampilkan permintaan dan keputusan.

Demo memakai workspace sementara dan mock Agent API di loopback. Data kembali ke contoh awal saat proses dimulai ulang. Empat percakapan ini dipetakan ke tool secara lokal, sehingga demo bisa dipakai tanpa model atau token dari layanan luar. Jika OpenKAIT dijalankan di mesin lain, teruskan port localhost OpenKAIT lewat SSH untuk membuka UI dari perangkat sendiri.

## Sambungkan outlet JagaApps

Simpan berkas JSON, lalu arahkan `OPENKAIT_JAGAAPPS_CONFIG` ke lokasi berkas itu. Nama di bawah `outlets` menjadi nama pilihan di layar JagaApps.

```json
{
  "outlets": {
    "Laundry Cabang A": {
      "base_url": "https://laundry.example.invalid",
      "token_env": "JAGA_LAUNDRY_CABANG_A_TOKEN"
    },
    "Cafe Cabang B": {
      "base_url": "https://cafe.example.invalid",
      "token_env": "JAGA_CAFE_CABANG_B_TOKEN"
    }
  }
}
```

1. Ganti `base_url` dengan alamat aplikasi outlet, tanpa akhiran `/api/agent/v1`. HTTPS diperlukan untuk server selain localhost.
2. Isi masing-masing variabel `token_env` di environment proses dengan token Agent API v1 berizin baca atau tulis untuk outlet tersebut. Contoh nilai placeholder adalah `<TOKEN_AGENT_OUTLET>`. Jalankan ulang OpenKAIT setelah mengganti konfigurasi atau token.
3. Di **Settings**, atur model yang mendukung function calling. Pilih **JagaApps** dan outlet. Model yang dipilih menerima hasil tool untuk menyusun jawaban.
4. Untuk permintaan pembatalan, buka JagaApps dari kartu dan masuk sebagai pemilik untuk menyetujui atau menolak. Gunakan **Muat ulang** untuk melihat riwayat terbaru.

Agent mengirim token sebagai Bearer hanya ke API outlet yang dipilih. Setiap perubahan mengirim `Idempotency-Key`. Jika koneksi terputus setelah perubahan dikirim, periksa riwayat outlet sebelum mengulang tindakan. JagaApps memegang otorisasi owner, status persetujuan, dan catatan audit.
