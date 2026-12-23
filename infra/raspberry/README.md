# Triển khai Raspberry

Máy đã kiểm: Pi4B4GB `rasp4gb`, Raspberry Pi OS aarch64 / Debian13.7, µStreamer5.4, webcam `/dev/video0` native MJPEG1920×1080@30. Không cài Rust compiler lên Pi.

## Đường dẫn đã cài

- `/opt/vietocr/vietocr-gateway`: binary ARM64 từ CI.
- `/etc/vietocr/gateway.json`: cấu hình runtime, root:vietocr0640.
- `/etc/vietocr/ingress.token`, `/etc/vietocr/telemetry.token`: credential máy riêng,0600.
- `/etc/vietocr/camera-desk.env`: camera loopback8080.
- `vietocr-gateway.service`, `vietocr-camera@desk.service`: đã enable và active.
- `/usr/local/bin/cloudflared`: bản2026.10.7, đã kiểm SHA-256 và chạy `--version`. Named tunnel Pi đang chạy bằng systemd.

User `vietocr` là tài khoản hệ thống không đăng nhập, có group video/spi/gpio; HTTP gateway không chạy root. SSH/RDP/Tailscale giữ nguyên. GPIO/TFT/còi chưa bật vì cần xác minh dây thực tế.

## Cài/cập nhật bundle đã build

```sh
# Thư mục staging phải riêng tư trước khi SCP credential từ Windows.
install -d -m 700 /home/admin/private-config
# Chuẩn bị gateway.json và hai token riêng trong private-config; không đưa chúng vào Git.
sudo sh install.sh /home/admin/vietocr-v4 /home/admin/private-config
systemctl status vietocr-gateway.service vietocr-camera@desk.service
curl http://127.0.0.1:5082/health/live
```

`install.sh` giới hạn quyền staging700/token600 trước khi kiểm config, thay binary nguyên tử rồi restart. Thành công sẽ xoá đúng hai bản sao token trong staging; credential live ở `/etc/vietocr/` vẫn giữ0600. Tham số thứ3 tuỳ chọn `gateway-test.json` chỉ dùng phát triển. Mẫu service/config nằm cạnh installer; chỉ chọn UVC mode webcam công bố và giữ capture trên loopback.

Kiểm lại 10/11/2026: Pi dùng compute/results `https://ocr.quangnew.tech`, telemetry dùng `/api/internal/v2/status` trên cùng hostname. Không cần SSH reverse-forward 15080/15082. Khi laptop tắt, backend/connector Windows phải mở lại theo DevTodo.md mục 8.4; dịch vụ Pi active không chứng minh compute đang chạy.

`install-tunnel.sh` cài riêng connector Pi bằng user `cloudflared`, config0640 và
UUID credential0600; không nhận `cert.pem` quản lý tài khoản Cloudflare. Sau khi
connector active phải kiểm tra HTTPS từ máy khác trước khi chuyển compute origin.
Hướng dẫn tên miền/DNS/Authorize và hai connector nằm ở `DevTodo.md` tại root.

## Kiểm tra tải không đụng database thật

Bundle CI có `admission_probe` chỉ bind loopback, tạo signing key/danh tính fixture trong bộ nhớ và dùng fake Supabase/compute nội bộ:

```sh
./admission_probe 1000 3 > admission-probe.json
```

Nó chạy mã auth/relay thật nhưng **không phải 1000 Google login/Supabase/OCR thật**. RSS bao gồm cả fixture và bộ phát tải trong cùng process. Không expose probe hoặc raw µStreamer ra Internet. `camera_probe http://127.0.0.1:8080 10` đo broker camera riêng.


<a id="can-a4"></a>

## Căn và cài khay A4

Trên `rasp4gb` đã cài sẵn. Đặt giấy A4 dọc sát chốt, rút tay và đợi một giây.
Mở **Camera Raspberry** để kiểm tra cả dòng đầu lẫn dòng cuối. Nếu thấy trọn
trang, bỏ qua phần này. Ảnh xem và ảnh lưu đều là JPEG với kích thước tùy phần giấy và nền nhìn thấy.

Webcam gửi MJPEG 1920 × 1080 cho µStreamer ở cổng 8080. Bộ nắn ảnh dùng
mốc khay, dò thêm các dịch chuyển nhỏ, bù méo ống kính và phối cảnh trong
một lần lấy mẫu. Gateway lấy luồng đã nắn ở cổng 18080 và chia sẻ cho các
client. Giữ cả hai cổng trên loopback. Không đưa chúng vào Cloudflare Tunnel.
Khi đóng camera, Pi ngừng nắn ảnh. Tải ảnh từ máy vẫn giữ nguyên ảnh của bạn.

### Nới lề A4

Với khay hiện tại, `"expand_percent": 10` trong `/etc/vietocr/a4-desk.json`
nới thêm tối đa 5% mỗi cạnh quanh bốn góc tính từ giao điểm các mép giấy.
Khi có đủ nền, trang sau nắn là 924 × 1306. Nếu không đủ nền, Pi giảm lề.
Nếu một góc nằm ngoài khung, Pi cắt vùng chữ nhật trên ảnh gốc quanh vị trí
giấy ước lượng, giữ nền thật, không đệm trắng. Để nắn đủ trang, cần thấy cả
bốn góc. Khi mép bị che, hệ thống có thể giữ mốc cũ hoặc ước lượng từ ba cạnh.
Dùng số nguyên 0–25. Đặt 0 hoặc bỏ trường này để dùng khung cũ 840 × 1188
với `inset`. Cài lại giữ cấu hình cũ nên khi nâng cấp cần thêm trường này
vào file trên Pi và kiểm tra theo bước 5 bên dưới.

### Chỉnh độ nét

Mặc định tắt làm nét. Nếu bật, Pi làm nét sau khi nắn trang, trước khi nén JPEG cho cả xem và chụp.
Trong `/etc/vietocr/a4-desk.json`, thêm hoặc sửa dòng `"sharpen": 0,`
ngay trước dòng `"quality"`. Dùng số nguyên từ 0 đến 100. Nếu chưa có
trường này, mặc định là 0. Đặt 0 để tắt hoặc thử 35 nếu nét bút có viền
sáng. Làm theo các bước 3–6 bên dưới, chỉ sửa `sharpen` và giữ nguyên
`corners`. Thay đổi áp dụng cho mọi người dùng camera và những ảnh chụp mới.
Nếu chữ đã mất chi tiết do sai tiêu cự hoặc rung, hãy chỉnh webcam trước.

### Khi di chuyển camera hoặc đổi khay

1. Đặt một tờ A4 mẫu. Nâng camera đến khi nhìn rõ cả bốn góc, chừa một
   khoảng nền nhỏ quanh giấy. Nếu góc giấy nằm ngoài cảm biến, phần mềm
   không thể khôi phục chữ ở ngoài khung.
2. Mở PowerShell, chạy `ssh -N -L 127.0.0.1:16784:127.0.0.1:8080 admin@rasp4gb`.
   Nhập mật khẩu Pi và giữ cửa sổ mở. Trên laptop mở
   [ảnh gốc](http://127.0.0.1:16784/snapshot), lưu ảnh rồi mở bằng Paint.
   Di chuột đến từng góc trang và ghi lại tọa độ pixel `[x,y]` tính từ góc
   trên trái của **ảnh gốc 1920 × 1080**. Sau đó nhấn Ctrl+C trong PowerShell.
3. Chạy `ssh admin@rasp4gb`. Sao lưu cấu hình hiện tại và mở trình soạn thảo.

   ```sh
   sudo cp -p /etc/vietocr/a4-desk.json /etc/vietocr/a4-desk.json.bak
   sudo nano /etc/vietocr/a4-desk.json
   ```

4. Thay bốn cặp số trong `corners` theo thứ tự **trên trái, trên phải,
   dưới phải, dưới trái**. Giữ `track` bằng 1 để dò mép gần vị trí khay.
   `radial` là hệ số méo của webcam hiện tại. Khi tắt nới lề, `inset` bằng 8 bỏ khoảng
   2 mm lề để tránh chốt. Nhấn Ctrl+O, Enter rồi Ctrl+X.
5. Kiểm tra trên một khung thật rồi khởi động lại bộ nắn ảnh nếu kiểm tra đạt.

   ```sh
   sudo -u vietocr python3 -IB /opt/vietocr/a4/scan.py /etc/vietocr/a4-desk.json --check &&
     sudo systemctl restart vietocr-a4.service
   ```

6. Thấy `A4 JPEG OK` thì đóng và mở lại camera trong app. Nếu căn sai, chạy
   `sudo cp -p /etc/vietocr/a4-desk.json.bak /etc/vietocr/a4-desk.json`
   rồi lặp lại bước 5.

### Cài mới hoặc cập nhật bộ nắn ảnh

Trước hết kiểm tra camera `desk` và gateway đã chạy trên Pi. Từ PowerShell
ở thư mục gốc của repo, chép mã nguồn sang Pi.

```powershell
ssh admin@rasp4gb "install -d -m 700 /home/admin/vietocr-a4"
$files = (Get-ChildItem -File infra/raspberry/a4 | Where-Object { $_.Extension -in '.cpp','.py','.sh','.json','.service' }).FullName
scp @files admin@rasp4gb:/home/admin/vietocr-a4/
ssh admin@rasp4gb
```

Trên Pi, chạy từng dòng. Dừng nếu có lỗi. Nếu dùng gói Gateway trên GitHub
Release, có thể vào thư mục `raspberry/a4` đã giải nén thay cho `~/vietocr-a4`.

```sh
cd ~/vietocr-a4
sudo apt-get update
sudo apt-get install --no-install-recommends g++ python3 python3-pil libturbojpeg0-dev libopencv-core-dev libopencv-imgproc-dev
sh build.sh
sudo sh install.sh
systemctl is-enabled vietocr-a4.service
curl -fsS http://127.0.0.1:18080/state
```

Kết quả cần có `OK` sau 8 bài kiểm tra, `Camera desk: a4`, `enabled` và
`"online": true`. Cài lại giữ nguyên file hiệu chuẩn trong `/etc/vietocr`.
Trong thư mục bộ nắn ảnh, chạy `sudo sh install.sh raw` để quay về webcam
gốc hoặc `sudo sh install.sh` để bật lại A4 sau khi cài lại gateway.
Nếu không thấy hình, kiểm tra `journalctl -u vietocr-a4.service -n 30 --no-pager`.

## Tự chạy sau reboot / Wi-Fi lên muộn

Camera, gateway, tunnel và bộ nắn ảnh A4 có `WantedBy=multi-user.target`, `Restart=on-failure`
và không chặn thử lại sau một vài lần lỗi. Gateway/tunnel đợi network-online.
Để enable lại runtime đã cài mà không chép credential hoặc restart dịch vụ
đang hoạt động: `sudo sh enable-autostart.sh`. Script cũng enable NetworkManager
wait-online và autoconnect cho profile Wi-Fi đang hoạt động.

Đã kiểm trên `rasp4gb` ngày 10/11/2026: cả ba `enabled`/`active`, Wi-Fi autoconnect
yes; không reboot hoặc ngắt Wi-Fi đang dùng. Hướng dẫn bật lại sau khi tắt laptop
và Pi: DevTodo.md mục 8.4–8.7. Compute/tunnel Windows vẫn cần mở lại bằng launcher.
