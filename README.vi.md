# GemVoice

[English](README.md) | Tiếng Việt

[![Latest release](https://img.shields.io/github/v/release/thuongtin/gemvoice)](https://github.com/thuongtin/gemvoice/releases/latest)
![Platform](https://img.shields.io/badge/platform-macOS%20%C2%B7%20Windows-lightgrey)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

GemVoice là ứng dụng chuyển giọng nói thành văn bản và chép lời file âm
thanh cho macOS và Windows. Ứng dụng được xây dựng trên
[Native Shell (nsh)](https://github.com/longbridge/nsh) với mô hình
`gemini-transcribe-1` của Google, lấy cảm hứng từ
[Hex](https://github.com/anomalyco/hex).

Giữ phím tắt, nói, rồi buông tay: chữ hiện ngay trong ứng dụng bạn đang gõ.
GemVoice cũng chép lời được file âm thanh và video, dùng bộ từ vựng riêng
của bạn hoặc kèm mốc thời gian và tên người nói.

![Home](docs/screenshots/home.png)

- **Đọc chính tả ngoại tuyến**: chọn Settings > Dictation engine > TinyASR
  rồi tải gói ngôn ngữ. Không cần khóa API. Xem [ghi công](THIRD-PARTY-NOTICES.md).
- **Nhẹ bộ nhớ theo mặc định**: nhận dạng giọng nói với Gemini chạy trên máy chủ của Google, nên máy
  bạn không phải tải hay nạp mô hình nào. Khi đóng cửa sổ, ứng dụng chạy nền
  ở khoảng 41 đến 45 MB trên Mac (đo bằng Activity Monitor, Apple silicon) và
  6 đến 10 MB trên Windows (đo bằng Task Manager).
- **Đủ nhanh để thay bàn phím**: chữ hiện khoảng 1 giây sau khi buông phím
  (trung vị 1,0 giây, 90% số lần ghi dưới 1,3 giây trong các lần đo của
  chúng tôi trên macOS).
- **Dùng bao nhiêu trả bấy nhiêu**: bạn dùng khóa Gemini API của chính mình.
  Trung bình mỗi câu tốn khoảng 0,000245 USD (xem [Chi phí](#chi-phí)), nên
  1 USD dùng được khoảng 4.000 câu.

## Mục lục

- [Tính năng](#tính-năng)
- [Cài đặt](#cài-đặt)
  - [macOS](#macos)
  - [Windows](#windows)
- [Khóa Gemini API](#khóa-gemini-api)
- [Quyền riêng tư](#quyền-riêng-tư)
- [Build từ mã nguồn](#build-từ-mã-nguồn)
- [CLI](#cli)
- [Chi phí](#chi-phí)
- [Giới hạn đã biết](#giới-hạn-đã-biết)
- [Đóng góp](#đóng-góp)
- [Bảo mật](#bảo-mật)
- [Giấy phép](#giấy-phép)
- [Ghi công](#ghi-công)

## Tính năng

- **Giọng nói thành văn bản**: phím tắt toàn cục, đặt được bất kỳ tổ hợp
  phím nào. Mặc định là Option trên macOS và Ctrl+Win trên Windows; phím F18
  hợp với một nút Stream Deck. Có hai chế độ Hold (giữ để nói) và Toggle
  (bấm để bật, bấm lần nữa để tắt), Esc để hủy.
  Ở chế độ Toggle, phím tắt chỉ gồm phím bổ trợ chỉ kích hoạt khi bạn bấm
  gọn một lần, nên Cmd+Tab, Cmd+Shift+Tab và các tổ hợp khác không bị ảnh
  hưởng; bấm thêm một phím bổ trợ trong lúc đang giữ sẽ hủy lượt ghi.
  Một HUD dạng viên thuốc nổi lên trên màn hình đang có con trỏ chuột, đặt ở
  Top, Bottom, Pointer hoặc tắt hẳn (Off) giống Hex; chế độ Pointer giữ HUD
  ngay dưới con trỏ và đi theo nó. Vòng tròn mờ báo đã nhận phím trong lúc
  micro khởi động; khi viền teal sáng lên thì bắt đầu nói. Ở chế độ Live (mặc
  định, Settings > Recording > Dictation mode) vòng tròn giãn thành viên thuốc
  và chữ trượt vào từ bên phải trong lúc bạn nói, chữ mới nhất màu trắng, qua `gemini-transcribe-live-1`;
  nếu luồng trực tiếp lỗi, bản ghi được gửi sang `gemini-transcribe-1` như
  cũ. Ở chế độ Batch, sóng âm và đồng hồ chạy theo lượt ghi; buông phím trước khi micro sẵn sàng thì lượt ghi bị
  hủy và không gửi âm thanh nào. Micro luôn đóng khi không ghi, trừ khi bạn
  tự bật đồng hồ đo mức âm.
- **Dán thông minh (macOS)**: dán bằng Cmd+V vào ô đang có con trỏ nhập
  (kiểm tra qua Accessibility). Clipboard cũ chỉ được trả lại khi có một ô
  văn bản đang được chọn; nếu không, chữ vừa chép nằm lại trong clipboard.
  Khi không dán được thì chỉ chép vào clipboard. Có nút "Paste last" để dán
  lại lượt gần nhất từ cửa sổ ứng dụng, menu bar và lịch sử.
- **Chèn chữ (Windows)**: chữ đi vào đúng ô đang được chọn lúc bạn bắt đầu
  nói, tối đa một lần; nếu bạn đã chuyển sang chỗ khác thì không chèn đi đâu
  cả và chữ nằm trong History. Các ô nhập kiểu cổ điển như Notepad nhận chữ
  trực tiếp, không qua clipboard. Trình duyệt, ứng dụng Electron, WinUI và
  terminal nhận chữ bằng cách dán qua clipboard; GemVoice trả lại clipboard
  của bạn sau đó và yêu cầu Windows không đưa chữ vừa chép vào lịch sử
  clipboard. Tắt cách này trong Settings > Output. GemVoice không bao giờ gõ
  vào cửa sổ của ứng dụng chạy quyền quản trị (administrator).
- **Âm thanh**: trộn kênh không làm mất tiếng nói trên micro nhiều kênh
  (reSpeaker XVF3800) hay micro stereo ngược pha (Yeti X), đồng hồ đo mức âm
  theo dBFS, ghi WAV mono 16 kHz, bộ lọc im lặng để không bao giờ gửi bản
  ghi trống, tùy chọn giảm âm lượng hệ thống khi đang ghi (75%, 50%, 25% hoặc
  tắt tiếng), mỗi lượt ghi tối đa 7 phút.
- **Từ vựng**: tối đa 1000 thuật ngữ, gửi kèm dưới dạng `customVocabulary`.
  Bật tắt, đổi tên, tìm kiếm được, và trên macOS nhập được (chỉ đọc) từ Hex
  (`~/Library/Application Support/hex/settings.json`). Mỗi thuật ngữ có thể
  kèm các cách nghe nhầm ("sounds like", ví dụ `ốc cà, o ca` cho Orca); trong
  mọi bản chép, các cách nghe nhầm này được thay bằng đúng thuật ngữ, theo
  ranh giới từ và không phân biệt hoa thường. Danh sách `sounds_like` của Hex
  cũng được nhập; nhập lại sẽ gộp cách viết mới vào thuật ngữ đã có. Phần
  sửa này áp cho cả từng từ có mốc thời gian, nên file SRT và TXT có mốc thời
  gian khớp với văn bản.
- **Transcribe File**: wav, m4a, mp3, flac, ogg, mp4, mov. Có hai chế độ vì
  mô hình bỏ qua từ vựng khi được yêu cầu tách người nói: *Vocabulary* (dùng
  từ vựng) và *Timestamps & Diarization* (mốc thời gian và tách người nói).
  File lớn được gửi qua Files API; với video, GemVoice tách lấy phần âm thanh
  trước. Xuất ra TXT, TXT có mốc thời gian, SRT hoặc JSON.
- **History**: tìm kiếm, sao chép, xóa, xem độ trễ và chi phí từng lượt;
  bản chép bị cắt ngang vì chạm giới hạn đầu ra của mô hình giữ nhãn
  Truncated.
- **Tự cập nhật**: kiểm tra bản phát hành GitHub mới nhất có chữ ký khi mở
  ứng dụng và khi bấm "Check for Updates..." (trong menu bar hoặc khay hệ
  thống, và ở thẻ About cuối trang Settings), xác minh chữ ký, thay ứng dụng
  rồi khởi động lại.
- **Settings**: khóa API lưu trong Keychain của macOS hoặc Credential Manager
  của Windows (nếu không có thì đọc `GEMINI_API_KEY`), nút Test Connection,
  chọn và thử micro, giảm âm lượng hệ thống, ngưỡng im lặng, cách dán, khởi
  động cùng máy, gợi ý ngôn ngữ, số mục lịch sử.
- **Biểu tượng trên menu bar (macOS) và khay hệ thống (Windows)**: bắt đầu
  và dừng ghi, hủy, dán lại lượt gần nhất (chỉ macOS), chuyển nhanh giữa các
  màn hình, khởi động cùng máy và Quit GemVoice.
- **Luôn chạy nền**: trên macOS, Cmd+Q hay đóng cửa sổ chỉ ẩn ứng dụng cùng
  biểu tượng Dock; trên Windows, đóng cửa sổ thì GemVoice vẫn nằm ở khay hệ
  thống. Phím tắt vẫn hoạt động, mở lại ứng dụng thì cửa sổ hiện lại. Muốn
  thoát hẳn, chọn Quit trong menu bar hoặc khay hệ thống.
- **Khởi động cùng máy** (Settings > General hoặc menu bar/khay hệ thống):
  GemVoice chạy nền ngay khi đăng nhập mà không mở cửa sổ. Mặc định tắt, chỉ
  chạy khi bạn tự bật.

Giao diện dùng tông xám than tối và trầm: token giao diện nằm trong
`nsh.json`, font hệ thống, viền mảnh và một màu nhấn xanh mòng két dùng
chung cho HUD ghi âm và biểu tượng ứng dụng.

## Cài đặt

Tải file đúng hệ điều hành của bạn ở
[bản phát hành mới nhất](https://github.com/thuongtin/gemvoice/releases/latest).

### macOS

Yêu cầu: máy Mac chip Apple silicon, macOS 14 trở lên.

1. Tải `GemVoice-<version>-macos-aarch64.tar.gz`. Bản phát hành được ký
   bằng Developer ID và đã qua công chứng (notarize) của Apple.
2. Giải nén và kéo `GemVoice.app` vào `/Applications`.
3. Mở GemVoice và cấp các quyền ứng dụng hỏi:
   - **Microphone**, để ghi âm;
   - **Accessibility**, để dán vào ứng dụng đang dùng;
   - **Input Monitoring**, để nhận phím tắt toàn cục.
4. Chọn TinyASR và tải gói ngôn ngữ, hoặc thêm khóa Gemini API vào Settings rồi bấm **Test Connection**.

Các bản sau tự cài qua "Check for Updates...". Nếu bạn đang dùng Hex với
cùng phím tắt, hãy thoát Hex hoặc đổi phím tắt của một trong hai ứng dụng.

### Windows

Yêu cầu: Windows x64. Các bản phát hành được build và kiểm thử trên
Windows 11.

1. Tải một trong hai file:
   - `GemVoice-<version>-windows-x86_64-setup.exe`: bộ cài cho riêng tài
     khoản của bạn, cài vào `%LOCALAPPDATA%\Programs\GemVoice` và không cần
     quyền quản trị;
   - `GemVoice-<version>-windows-x86_64-portable.zip`: cùng thư mục ứng
     dụng đó, giải nén rồi chạy `GemVoice.exe`.

   File `GemVoice-<version>-windows-x86_64.zip` là gói ứng dụng tự tải khi
   cập nhật, bạn không cần tải. `SHA256SUMS-windows.txt` liệt kê mã SHA-256
   của mọi file Windows.
2. Bản Windows chưa được ký số (code signing) nên SmartScreen sẽ cảnh báo ở
   lần chạy đầu. Bấm **More info**, rồi **Run anyway**.
3. Nếu micro bị chặn, vào Settings > Privacy & security > Microphone và bật
   **Microphone access** cùng **Let desktop apps access your microphone**.
   Windows không cần cấp thêm quyền nào cho phím tắt hay việc chèn chữ.
4. Chọn TinyASR và tải gói ngôn ngữ, hoặc thêm khóa Gemini API vào Settings rồi bấm **Test Connection**.

Các bản sau tự cài qua "Check for Updates..." trong menu ở khay hệ thống.
Gỡ bản cài bằng Settings > Apps > Installed apps; với bản portable, thoát
ứng dụng từ khay hệ thống rồi xóa thư mục. Cài đặt, lịch sử và khóa API của
bạn được giữ lại, trừ khi bạn chọn xóa chúng lúc gỡ.

## Khóa Gemini API

GemVoice gọi thẳng Gemini Developer API bằng khóa của bạn, không qua máy chủ
trung gian nào của GemVoice.

1. Tạo khóa ở [Google AI Studio](https://aistudio.google.com/apikey).
2. Khóa cần có quyền dùng `gemini-transcribe-1`. Nếu dùng thường xuyên, hãy
   gắn project của khóa vào một tài khoản thanh toán (gói trả phí).
3. Người đăng ký Google AI Pro và Ultra nhận tín dụng Google Cloud hằng
   tháng qua [Google Developer Program](https://developers.google.com/profile/help/benefits),
   có thể dùng để trả phí Gemini API. Liên kết tài khoản thanh toán nhận tín
   dụng với project của khóa và theo dõi số dư ở
   [aistudio.google.com/billing](https://aistudio.google.com/billing).
   Điều khoản của Google quyết định tín dụng chi trả cho những gì; hãy đọc kỹ
   trước khi dựa vào nó.

Khóa được lưu trong Keychain của macOS hoặc Credential Manager của Windows
(`com.thuongtin.gemvoice/GEMINI_API_KEY`). CLI cũng đọc biến môi trường
`GEMINI_API_KEY`. Khóa không bao giờ bị in ra hay ghi vào log.

## Quyền riêng tư

- Gemini vẫn là mặc định. Khi chọn TinyASR, ứng dụng xử lý chính tả trên
  máy, kể cả khi có lỗi. Live bắt đầu ngay nếu đã chọn ngôn ngữ hoặc chỉ
  cài một ngôn ngữ. Với nhiều ngôn ngữ, Auto-detect nghe đoạn đầu, kiểm
  tra lại khi có thêm tiếng nói và nhận diện độc lập sau khi thả phím.
  Câu ngắn có thể kết thúc trước khi hiện chữ xem trước. Kết quả cuối
  dùng toàn bộ bản ghi, ưu tiên mọi thuật ngữ đang bật (tối đa 1000,
  theo thứ tự lưu, sau khi lọc trùng) và áp dụng tất cả quy tắc thay thế
  cục bộ. Thuật ngữ mà mô hình viết bằng một token thì không được ưu tiên.
- Khi TinyASR gặp lỗi, chỉ bản ghi lỗi gần nhất được giữ trong thư mục dữ
  liệu tại `tinyasr/last-failed.wav`. Mở Settings > TinyASR > Show saved
  recording để tìm hoặc xóa file. Nhấn Escape để hủy mà không lưu.
- Chính tả bằng Gemini và các file bạn chủ động chép lời được gửi đến
  Gemini API theo điều khoản của gói đang dùng.
- Bản ghi im lặng bị chặn ngay trên máy và không bao giờ được gửi đi.
- Cài đặt, lịch sử và từ vựng (`settings.json`, `history.json`,
  `vocabulary.json`) nằm trên máy của bạn, tại:
  - macOS: `~/Library/Application Support/com.thuongtin.gemvoice`
  - Windows: `%APPDATA%\com.thuongtin.gemvoice`

  Đặt `GEMVOICE_DATA_DIR` để dùng thư mục khác, ví dụ khi chạy thử.
- Trên Windows, bộ nghe bàn phím chỉ nhận diện phím Escape, các phím bổ trợ
  và phím tắt bạn đã đặt; mọi phím khác đều ẩn danh và không bao giờ được
  ghi lại.
- Thông tin chẩn đoán được ghi vào `logs/gemvoice-YYYY-MM-DD.jsonl` trong
  cùng thư mục (Settings > Diagnostics cho biết thư mục và cho phép tắt).
  File chỉ chứa thời gian xử lý, mức âm, mã lỗi, số token và kết quả dán;
  không bao giờ có khóa API, nội dung chép lời, từ vựng hay clipboard. Mỗi
  file tối đa 5 MB và bị xóa sau 7 ngày.
- GemVoice tải gói ngôn ngữ từ Hugging Face khi bạn yêu cầu và kiểm tra
  bản cập nhật trên GitHub.

## Build từ mã nguồn

Yêu cầu:

- macOS 14 trở lên trên Apple silicon, hoặc Windows x64 có Rust toolchain
  MSVC.
- [`nsh`](https://github.com/longbridge/nsh) 0.12.0 và Rust toolchain
  (edition 2024).
- Một khóa Gemini API có quyền dùng `gemini-transcribe-1` nếu muốn chạy thử
  với API thật.

Trên macOS:

```sh
nsh run                         # development run
GEMVOICE_DATA_DIR=$(mktemp -d) nsh run  # run with a throwaway profile
nsh build --release             # .nsh/out
nsh package --target macos --sign -  # .nsh/out/GemVoice.app (ad hoc signed)
scripts/verify.sh               # check, clippy, tests, build, package
```

Bản build ký ad hoc có thể phải cấp lại quyền Microphone, Accessibility và
Input Monitoring sau mỗi lần build, vì macOS gắn các quyền này với chữ ký.

Người bảo trì ký và phát hành bằng:

```sh
scripts/release-macos.sh --install  # Developer ID sign, notarize, staple, install
scripts/release-macos.sh --publish  # ... and publish a signed update on GitHub
```

Trên Windows, `nsh run` và `nsh build --release` dùng giống hệt. Bản phát
hành (thư mục ứng dụng, ZIP portable, bộ cài cho từng tài khoản và mã
SHA-256) cần [NSIS 3](https://nsis.sourceforge.io/) có trong `PATH`:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\windows\build-installer.ps1
```

### Cấu trúc thư mục

```
App.tsx, src/*.tsx      TSX UI: sidebar screens, menu bar, HUD
src/format.ts, state.ts Pure helpers and shared signals
ext/gemvoice-core       Rust library + `gemvoice` CLI (no UI dependency)
  gemini/               request, response, client (inline + Files API), cost, errors
  platform/             mic capture, key tap, paste, permissions, ducking, login item
    windows/            Windows adapters: keyboard hooks, insertion, clipboard, volume,
                        Credential Manager, single instance, uninstall
  engine/               dictation engine (state machine runner, file jobs)
  wav, vocab, sounds_like, hotkey, state_machine, storage, settings, history, keychain, hex_import
ext/gemvoice-native     nshm module exposing the engine to TSX as `GemVoice`
scripts/                verify.sh, release-macos.sh
scripts/windows/        build-installer.ps1, gemvoice.nsi (NSIS setup)
```

[AGENTS.md](AGENTS.md) (tiếng Anh) mô tả chi tiết kiến trúc, quy tắc kỹ
thuật và các cách xử lý riêng cho giới hạn của nsh.

## CLI

```sh
cd ext/gemvoice-core
cargo run --release --bin gemvoice -- transcribe talk.m4a --vocab --json
cargo run --release --bin gemvoice -- transcribe meeting.mp4 --diarize
cargo run --release --bin gemvoice -- transcribe note.wav --vocab --hex-vocab
cargo run --release --bin gemvoice -- test-connection
cargo run --release --bin gemvoice -- import-hex
```

`--hex-vocab` thêm các thuật ngữ của Hex vào một bản sao từ vựng trong bộ
nhớ và bật chúng lên, kể cả khi bản đã lưu đang tắt. Các giá trị `--term`
được gửi làm từ vựng và không bao giờ bị cách nghe nhầm ("sounds like") của
thuật ngữ khác viết đè.

## Chi phí

`gemini-transcribe-1` có giá 1,25 USD cho mỗi 1 triệu token âm thanh đầu
vào (khoảng 25 token cho mỗi giây âm thanh) và 7,50 USD cho mỗi 1 triệu
token đầu ra. Một bản ghi 5 giây tốn khoảng 0,0003 USD. Qua 128 bản ghi thật
(mỗi bản khoảng 12 từ, nói trong 4 giây), chi phí trung bình là 0,000245 USD
mỗi câu. Google đặt giá và có thể thay đổi; mỗi mục trong lịch sử đều ghi
số token và chi phí của riêng nó.

Đọc chính tả Live (`gemini-transcribe-live-1`) đắt gấp đôi: 2,50 USD cho
mỗi 1 triệu token âm thanh đầu vào và 15,00 USD cho mỗi 1 triệu token đầu
ra. Live API không trả số token, nên GemVoice ước tính (25 token mỗi giây âm
thanh, 1 token đầu ra cho mỗi 4 ký tự). Lịch sử ghi rõ mỗi lượt là Live hay
Batch.

## Giới hạn đã biết

- Bản phát hành chỉ có cho macOS trên Apple silicon và Windows x64; chưa có
  bản cho Mac chip Intel, Windows on Arm hay Linux.
- Bản Windows chưa được ký số nên SmartScreen cảnh báo ở lần chạy đầu.
- Trên Windows không có "Paste last" (nút này sẽ gõ ngược vào chính
  GemVoice), và tính năng nhập từ Hex chỉ có trên macOS.
- Cần kết nối mạng và khóa Gemini API; không có chế độ ngoại tuyến.
- Từ vựng bị bỏ qua khi yêu cầu mốc thời gian hoặc tách người nói, vì vậy
  Transcribe File có hai chế độ.
- Xem [AGENTS.md](AGENTS.md#nsh-limitations-and-workarounds) để biết các
  giới hạn riêng của nsh và cách đã xử lý.

## Đóng góp

Mọi đóng góp đều được chào đón, trong khuôn khổ các quy tắc ở
[CONTRIBUTING.md](CONTRIBUTING.md) (tiếng Anh). Tóm tắt:

- Mở issue và thống nhất trước khi làm một tính năng hoặc thay đổi hành vi.
  Sửa lỗi nhỏ và sửa tài liệu có thể gửi pull request luôn.
- Mỗi pull request chỉ giải quyết một việc, tách nhánh từ `main`.
- `scripts/verify.sh` phải chạy qua, không có cảnh báo và không tắt lint.
- Không bao giờ commit thông tin bí mật và không bao giờ ghi log khóa, nội
  dung chép lời, từ vựng hay clipboard.
- Commit theo chuẩn Conventional Commits và có dòng DCO `Signed-off-by`.
- Code, commit và tài liệu viết bằng tiếng Anh; README này là bản dịch tiếng
  Việt duy nhất.

Mọi người tham gia đều tuân theo [Bộ quy tắc ứng xử](CODE_OF_CONDUCT.md).

## Bảo mật

Vui lòng không báo lỗ hổng bảo mật qua issue công khai. Xem
[SECURITY.md](SECURITY.md) để biết cách báo riêng.

## Giấy phép

GemVoice phát hành theo [giấy phép MIT](LICENSE).

## Ghi công

- [Hex](https://github.com/anomalyco/hex): GemVoice theo trải nghiệm chuyển
  giọng nói thành văn bản của Hex, nhập được cài đặt của Hex, và cách chèn
  chữ trên Windows dựa theo thiết kế lưu rồi trả lại clipboard của Hex.
- [Native Shell (nsh)](https://github.com/longbridge/nsh), framework ứng
  dụng.
- Mô hình `gemini-transcribe-1` của Google trên Gemini Developer API.
