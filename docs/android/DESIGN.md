# GemVoice Android: điện thoại làm micro cho Mac

Tài liệu này gồm hai phần: (1) báo cáo nghiên cứu cách Hex (`anomalyco/hex`) liên kết điện thoại với máy tính, (2) thiết kế và lý do của bản MVP GemVoice Android trong nhánh `thuongtin/android-companion-app`.

## 1. Hex làm gì

Nguồn đã đọc: repo `anomalyco/hex` (nhánh `dev`, app Android trong `android/`), hai nhánh Labs chưa merge `origin/labs-phone-dictates-through-desktop` và `origin/labs-phones-openai-route` (cập nhật 2026-12-10, tài liệu `docs/phones.md` chỉ có trên nhánh này), cùng release notes trên GitHub.

- **App Android của Hex** là một bàn phím (IME) chép lời bằng model chạy trên máy. Nó không cần máy tính.
- **Liên kết với máy tính** chỉ có ở nhánh Labs, tắt mặc định. Hướng đi là *điện thoại gửi audio lên máy tính, máy tính chép lời và trả TEXT về điện thoại*; bàn phím trên điện thoại chèn text vào app đang mở trên điện thoại. Nếu không tới được máy tính thì dùng lại model trên điện thoại. Không đồng bộ lịch sử, Vocabulary hay cài đặt.
- **Pair**: máy tính hiện mã 10 ký tự Crockford (`ABCDE-FGHJK`, một lần, 5 phút, sai 5 lần thì huỷ) và QR `hex-pair://v1?url=..&code=..`. Điện thoại `POST /pair` để đổi mã lấy token `hexp_...`; máy tính chỉ lưu SHA-256 của token, tối đa 16 điện thoại.
- **Giao thức**: HTTP trên cổng 47831. Route có Bearer token: `/health`, `/capabilities`, `POST /transcriptions` (WAV tối đa 30 s, 6 MiB) và `/streams`. 429 khi quá tải; 10 lần sai mỗi IP mỗi phút thì khoá 1 phút. Không lưu audio.
- **Mạng**: ba chế độ: `tailnet` (mặc định, chỉ bind địa chỉ Tailscale), `local_network` (LAN, **không mã hoá**) và `this_computer` (127.0.0.1, dùng kèm `tailscale serve`). Không bao giờ bind `0.0.0.0`, `::` hay IP public. Địa chỉ lấy theo routing table, quét lại mỗi 5 s, kiểm Host header. Không mDNS, không relay, không tài khoản.
- **Khác mạng**: dựa vào Tailscale; ngoài tailnet thì không kết nối được và quay về model trên điện thoại.

## 2. GemVoice Android làm gì

GemVoice không có model chạy trên điện thoại (chỉ được dùng `gemini-transcribe-1` và `gemini-transcribe-live-1`, và khoá API nằm trên Mac), nên hướng gần Hex nhất mà vẫn có ích là **đảo chiều đích đến của chữ**:

- Điện thoại là **micro và nút nói** của Mac. Bấm giữ (hoặc chạm để bật/tắt) trên điện thoại, nói, và chữ được **dán vào ô nhập đang focus trên Mac**, như khi giữ phím tắt trên Mac.
- Mac chạy đúng pipeline dictation sẵn có: Batch hoặc Live theo cài đặt, Vocabulary, `sounds_like`, HUD, History, ducking và smart paste. Điện thoại không chạm tới khoá API, không gọi Gemini.
- Điện thoại thấy trạng thái (đang ghi, đang chép, đang dán), chữ Live khi Mac ở chế độ Live, và kết quả cuối (chữ đã dán và thông báo như HUD của Mac).

| | Hex (Labs) | GemVoice |
|---|---|---|
| Ai chép lời | Máy tính (hoặc model trên điện thoại) | Mac, chỉ hai model Gemini đã có |
| Chữ đi về đâu | Về điện thoại, chèn bằng IME | Dán vào ô focus trên Mac |
| Pair | Mã 10 ký tự + QR, token SHA-256 | Giống: mã 10 ký tự Crockford, QR, token `gvp_` lưu SHA-256 |
| Truyền tải | HTTP, upload WAV hoặc stream | WebSocket, PCM16 16 kHz 100 ms mỗi frame, trạng thái đẩy về |
| Mã hoá | Không trên LAN, Tailscale lo trên tailnet | TLS luôn bật, cert tự ký được pin bằng SHA-256 trong QR |
| Mạng | Một chế độ chọn được | Tailnet và LAN private cùng lúc, không bao giờ public |
| Khám phá | Không mDNS | Không mDNS: địa chỉ nằm trong QR |
| Đồng bộ | Không | Không (History, Vocabulary ở lại trên Mac) |

## 3. Kiến trúc

```
Pixel (Compose)                                   Mac (GemVoice, nsh + Rust)
MicStreamer (AudioRecord 16 kHz) --PCM16 frames--> phones::session --RemoteMic--> engine (như phím tắt)
LinkClient (OkHttp, TLS pin)     <--state/result-- phones::session <--PhoneView--  engine.phone_view()
                                                                                    paste vào ô focus
```

### Mac (`ext/gemvoice-core/src/phones/`, `ext/gemvoice-native/src/phones.rs`, `src/Phones.tsx`)

- `server.rs`: một listener TCP cho mỗi địa chỉ `network::listen_addresses` trả về (địa chỉ tailnet `100.64.0.0/10` hoặc `fd7a:115c:a1e0::/48`, và địa chỉ LAN RFC 1918 hoặc ULA mà routing table dùng), quét lại mỗi 5 s. Peer phải cùng loại mạng với địa chỉ nó gọi tới. Tối đa 16 kết nối. Cổng 47832.
- `tls.rs`: cert ECDSA P-384 tự ký (rcgen, aws-lc-rs), tạo lần đầu, lưu `phone-link-cert.der` và `phone-link-key.der` quyền 0600 trong thư mục data, giữ qua các lần khởi động để pin không đổi.
- `session.rs`: TLS, rồi WebSocket. Path và token được kiểm **trước** khi nâng cấp: token sai trả HTTP 401, path lạ 404, và đều tính vào `limiter.rs` (10 lần sai mỗi địa chỉ mỗi phút thì khoá 1 phút).
- `registry.rs`: `phones.json` (0600): bật/tắt, cổng, danh sách điện thoại `{id, name, token_sha256, created_ms, last_seen_ms}`, tối đa 8. Mã pair chỉ ở trong bộ nhớ: một lần, 5 phút, sai 5 lần thì huỷ.
- `engine/remote.rs` và `platform/audio_remote.rs`: `RemoteMic` thay micro thật cho một phiên; engine chạy như khi bấm phím tắt (state machine, gate im lặng, Live, paste). `PhoneView` báo phase, chữ Live, thông báo và kết quả của đúng phiên đó.
- Native `GemVoicePhones` (`status`, `setEnabled`, `startPairing`, `cancelPairing`, `forget`) và thẻ "Phone link" trong Settings: công tắc, địa chỉ đang nghe, nút "Pair a Phone" hiện QR + mã + đồng hồ đếm ngược, danh sách điện thoại với trạng thái và nút Forget.

### Giao thức (phiên bản 1)

- `wss://<addr>:47832/v1/pair`: phone gửi `{"type":"pair","code","name"}`, Mac trả `{"type":"paired","token","id","mac"}` hoặc `{"type":"error","code"}` (`pairing-code-wrong`, `pairing-not-started`, `too-many-phones`, `storage`, `bad-request`).
- `wss://<addr>:47832/v1/link` với `Authorization: Bearer gvp_...`: Mac chào `hello {mac, mode, apiVersion}`; phone gửi `start`, các frame nhị phân PCM16LE mono 16 kHz (3200 byte = 100 ms), rồi `stop` hoặc `cancel`, và `ping` mỗi 15 s; Mac gửi `state {phase, live, text, message}`, một `result {text, message, ok}` khi xong, `error {code}` (`busy` khi Mac đang dictation khác) và `pong`. Tin nhắn chữ tối đa 1024 byte, audio tối đa 32000 byte mỗi tin.
- Link pair (nội dung QR): `gemvoice://pair?v=1&a=<địa chỉ:cổng,...>&c=<mã>&f=<sha256 cert>&n=<tên Mac>`.

### Android (`android/`)

- Kotlin + Jetpack Compose, minSdk 28, targetSdk 36, toolchain giống `orca-fleet-mobile` (AGP 8.7.3, Kotlin 2.0.21, Compose BOM 2024.12.01, OkHttp 4.12, JDK 17).
- `link/PairLink.kt` (đọc QR), `Protocol.kt`, `PinnedTrust.kt` (TrustManager chỉ nhận đúng cert có SHA-256 trong QR; HostnameVerifier kiểm lại pin vì Mac được gọi bằng IP; đây là chỗ duy nhất trong app có `@SuppressLint`, cho `CustomX509TrustManager`: lint báo mọi class implement `X509TrustManager`, còn cert tự ký chỉ biết qua fingerprint thì trust manager của hệ thống và network security config đều không diễn đạt được. Cách lint-clean duy nhất là nhét cả cert (khoảng 420 byte) vào QR, làm QR dày gấp đôi, nên không chọn), `Pairer.kt`, `LinkClient.kt` (thử lần lượt các địa chỉ, nhớ địa chỉ trả lời trước, reconnect 1 đến 15 s, ping 15 s, coi link chết sau 40 s im lặng), `PairingStore.kt` (token mã hoá AES-GCM bằng khoá trong Android Keystore, không backup).
- `audio/MicStreamer.kt`: `AudioRecord` nguồn `VOICE_RECOGNITION`, 16 kHz mono PCM16, frame 100 ms; frame cuối được gửi trước `stop`.
- UI một màn hình: thanh trên (tên Mac + chấm trạng thái), khung chữ (Live hoặc kết quả cuối), dòng gợi ý, nút nói 120 dp (giữ trên 350 ms là push-to-talk, chạm ngắn là bật/tắt), nút Cancel. Mọi vùng có chiều cao cố định (`weight`, `height`, chữ một dòng, nút Cancel giữ chỗ bằng `alpha`), nên đổi trạng thái không làm nhảy layout. Hai sheet (`PairSheet`, `MacSheet`) dùng `AppModalBottomSheet` chống nhảy (insets đáy, `statusBarsPadding().padding(top = 12.dp)`, `skipPartiallyExpanded`).
- Pair bằng máy quét QR của Google Play services (không cần quyền CAMERA), dán link, hoặc mở link `gemvoice://pair` (luôn hỏi lại trước khi pair, không pair ngầm).
- Micro và kết nối chỉ sống khi app ở foreground (`onStart`/`onStop`); ra nền thì huỷ dictation đang chạy và đóng link.

## 4. Quyết định và lý do

1. **Điện thoại làm micro, chữ vào Mac** thay vì chữ về điện thoại như Hex: GemVoice không có model trên điện thoại và không được thêm model khác; khoá Gemini nằm trên Mac và không được rời Mac. Đây cũng là đúng yêu cầu nghiệm thu (chữ vào ô nhập trên Mac).
2. **TLS luôn bật với cert tự ký được pin**: Hex để LAN không mã hoá; với GemVoice audio là giọng nói của người dùng và token là quyền điều khiển việc dán chữ, nên mã hoá cả trên LAN. Pin SHA-256 trong QR thay cho CA: không cần tên miền, không dịch vụ trả phí, và điện thoại biết chắc mình nói chuyện với đúng Mac trên mọi mạng.
3. **WebSocket** thay vì upload WAV: một kết nối hai chiều cho audio stream (Live cần audio thời gian thực) và trạng thái đẩy về (Live text, kết quả), dùng lại `tungstenite` + `rustls` mà Live API đã có.
4. **Tailnet và LAN private cùng lúc, không có tuỳ chọn chọn mạng**: TLS pin làm LAN an toàn ngang tailnet, nên bỏ được bước cấu hình. Không bao giờ bind địa chỉ public, `0.0.0.0` hay `::`, peer phải cùng loại mạng. Không relay, không tài khoản, không mDNS (địa chỉ đi trong QR, Mac đổi IP thì pair lại).
5. **Không kiểm Host header** (Hex có): Host header chống DNS rebinding cho trình duyệt; ở đây mọi route đòi TLS pin (trình duyệt không vượt qua được cert tự ký) và Bearer token.
6. **`phones.json` riêng**, không nhét vào `settings.json`: settings được ghi theo từng thay đổi của UI; danh sách điện thoại có hash token, cần quyền 0600 và khoá riêng.
7. **Kotlin/Compose**, không dùng nsh cho Android: nsh 0.9 có `nsh package --target android`, nhưng engine GemVoice (cpal, CGEventTap, paste) chỉ có cho macOS và Windows, và app điện thoại chỉ cần micro + mạng. Compose cho phép làm theo bài học chống nhảy UI đã có.
8. **Ducking giữ nguyên**: dictation từ điện thoại vẫn hạ âm lượng Mac như bình thường (người nói đang ở gần Mac).
9. **Chỉ một dictation một lúc**: nếu Mac đang dictation (từ phím tắt hay điện thoại khác) thì điện thoại nhận `busy`. Điện thoại rớt kết nối giữa chừng thì Mac huỷ phiên đó.

## 5. Mô hình đe doạ

- Người trong cùng LAN dò cổng: không có token thì nhận 401 trước khi WebSocket mở, và bị khoá sau 10 lần sai mỗi phút. Không có route nào không cần token ngoài `/v1/pair`, mà route này chỉ chạy khi người dùng đang mở "Pair a Phone" trên Mac.
- Đoán mã pair: 50 bit, 5 phút, sai 5 lần huỷ mã, cộng với khoá theo địa chỉ.
- Giả làm Mac (ARP/DNS spoof trên LAN): điện thoại chỉ nhận cert có đúng SHA-256 trong QR.
- Link `gemvoice://pair` độc từ web: app chỉ điền sẵn vào sheet và hỏi lại, người dùng thấy tên Mac trước khi pair.
- Lộ token: lưu trên điện thoại bằng khoá Keystore, không backup; Mac chỉ giữ SHA-256. Forget trên Mac đóng link trong khoảng 1 s.
- Log: chỉ id điện thoại, mã lỗi và số đếm (`phones.refused`, `phones.pair`, `phones.link`, `phones.dictation`); không ghi token, mã pair, tên, địa chỉ hay transcript.

## 6. Việc còn lại

- Khám phá tự động (mDNS/Bonjour) khi Mac đổi IP trong LAN; hiện cần pair lại (tailnet thì ổn định).
- Forget trên điện thoại chưa báo cho Mac (Mac vẫn liệt kê điện thoại tới khi Forget trên Mac; token cũ vẫn hợp lệ cho tới lúc đó).
- Một điện thoại chỉ nhớ một Mac.
- Chưa có foreground service: tắt màn hình hoặc chuyển app thì dừng dictation.
- Module `phones` có bật cho Windows (`cfg`), nhưng chưa được biên dịch và nghiệm thu trên máy Windows.
- App Android chưa ký release và chưa phát hành (chỉ bản debug để nghiệm thu).
