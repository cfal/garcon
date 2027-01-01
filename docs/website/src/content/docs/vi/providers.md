---
title: "Nhà cung cấp và mô hình"
description: "Cấu hình đăng nhập gốc và hồ sơ nhà cung cấp API, chọn giao thức endpoint, bật Trò chuyện trực tiếp và khám phá danh sách mô hình."
---

Việc chọn tác nhân và mô hình phụ thuộc vào trình thực thi. Trước hết hãy chọn nơi công việc chạy, rồi chọn tích hợp và mô hình khả dụng trên máy tính đó.

## Tác nhân gốc {#native-agents}

Garcon tích hợp Claude Code, Codex, Google Antigravity, Cursor Agent, OpenCode, Amp, Factory Droid, Vercel fx và Pi. Hãy giữ CLI, thông tin xác thực và cấu hình gốc của chúng trên tài khoản trình thực thi chạy chúng. Danh mục hiện tại của Garcon là nguồn chuẩn cho mô hình, mức suy luận, chế độ quyền, hình ảnh, fork và định hướng.

Luồng đăng nhập Claude Code, Codex và Google Antigravity nằm trong **Cài đặt > Máy chủ > Nhà cung cấp**. Mục **Tác nhân khác** gồm các tích hợp còn lại. Gói thuê bao CLI được hỗ trợ có thể dùng ở những nơi CLI đó cho phép; Garcon không thay thế quy tắc tính phí hoặc xác thực của nhà cung cấp.

Không phải tích hợp nào cũng hỗ trợ endpoint tùy chỉnh hoặc mọi điều khiển. Ví dụ, Claude dùng endpoint tương thích Anthropic Messages; Codex yêu cầu hỗ trợ Responses API. Đừng chọn endpoint chỉ có Chat Completions cho Codex.

[Vercel fx](/vi/agents/#vercel-fx) dùng hồ sơ fx gốc của trình thực thi. Hãy cấu hình kết nối trong chính fx. Garcon kiểm tra đăng nhập và liệt kê mô hình từ thư mục làm việc của trình thực thi. Cài đặt fx riêng theo dự án có thể chọn kết nối khác khi cuộc trò chuyện bắt đầu.

## Nhà cung cấp tùy chỉnh {#custom-providers}

Trong **Nhà cung cấp**, hãy thêm hồ sơ Anthropic Messages hoặc tương thích OpenAI. Hồ sơ mô tả một tài khoản cụ thể, cấu hình endpoint và danh sách mô hình, chứ không chỉ là tên thương hiệu nhà cung cấp. Các mẫu có sẵn gồm Ollama, OpenRouter, Gemini, Fireworks, Together, Alibaba Cloud và Z.AI.

Nhập endpoint và thông tin xác thực. Trong **Có thể dùng trên**, chọn các trình thực thi được phép. Hồ sơ mới bắt đầu với **Local** được chọn, nên hãy bỏ chọn nó nếu chỉ dùng từ xa. Chọn **Kiểm tra từ** riêng để kiểm tra endpoint và lấy danh sách mô hình, rồi lưu. Kết quả khám phá là dữ liệu nháp cho đến khi lưu. Hãy dùng hồ sơ riêng cho các tài khoản riêng hoặc danh sách mô hình riêng theo máy.

Đọc phần [gán trình thực thi](/vi/executors/providers/) trước khi chia sẻ hồ sơ giữa các máy tính. `localhost` trong một endpoint luôn nghĩa là trình thực thi đang gửi yêu cầu.

## Proxy của nhà cung cấp {#provider-proxies}

Với đăng nhập gốc, mở **Cấu hình proxy** dưới các điều khiển đăng nhập trong **Nhà cung cấp** hoặc trên tab **Tác nhân khác**. Thao tác này thay đổi tác nhân trên trình thực thi đã chọn. Với hồ sơ tùy chỉnh, chọn **Sửa > Cấu hình proxy**, rồi chọn **Áp dụng** và **Lưu**. Chính sách proxy của hồ sơ áp dụng trên các trình thực thi được gán, ngay cả khi CLI gốc dùng hồ sơ đó.

| Chế độ | Hành vi |
| --- | --- |
| Kế thừa | Dùng biến môi trường proxy của trình thực thi. Đây là mặc định. |
| Trực tiếp | Xóa biến proxy cho tác nhân và bỏ qua proxy cho các lệnh gọi API trực tiếp. |
| Tùy chỉnh | Nhập địa chỉ gốc của proxy HTTP như `http://proxy.example:3128` cho đích HTTP hoặc HTTPS. Để trống ô proxy của giao thức (HTTP hoặc HTTPS) để kết nối trực tiếp. |

Proxy tùy chỉnh dùng CONNECT cho đích HTTPS. Bỏ thông tin xác thực và đường dẫn. Danh sách bỏ qua mặc định là `localhost,127.0.0.1`. Tiến trình tác nhân đang chạy giữ nguyên môi trường lúc khởi chạy của nó. Công cụ do tiến trình đó mở ra có thể kế thừa môi trường ấy.

**Kiểm tra** và **Lấy danh sách mô hình** bảo vệ các khóa đã lưu khi proxy trong bản nháp khác với proxy đã lưu. Hãy xác minh đường đi trước khi lưu hoặc nhập trực tiếp một khóa cho lần kiểm tra. Proxy có thể đọc được lưu lượng HTTP không mã hóa.

## Trò chuyện trực tiếp {#direct-chat}

Trò chuyện trực tiếp tắt theo mặc định. Bật **Cài đặt > Ứng dụng > Hành vi > Cho phép trò chuyện trực tiếp** để hội thoại chỉ với mô hình qua Anthropic Messages, OpenAI Responses hoặc Chat Completions. Cuộc trò chuyện trực tiếp vẫn giữ liên kết với dự án và có thể nhận ngữ cảnh được cung cấp rõ ràng, nhưng không có công cụ hệ thống tệp của tác nhân lập trình.

Lượt nhắc tệp, prompt, script và tin nhắn vẫn có thể gửi nội dung dự án đến mô hình. Hãy dùng tích hợp tác nhân khi tác vụ cần thực thi công cụ.

## Cửa sổ ngữ cảnh Claude {#claude-context-windows}

Claude Code yêu cầu phiên bản 2.1.238 trở lên. ID mô hình kết thúc bằng `[Nk]`, với N nguyên từ 100 đến 1000, cấu hình cửa sổ tự động rút gọn riêng cho từng cuộc trò chuyện tính bằng nghìn token. Mức trần nên phản ánh giới hạn đầu vào được hỗ trợ, không phải đầu vào cộng đầu ra. Danh sách mô hình của nhà cung cấp tùy chỉnh phải bao gồm đúng ID có chú thích đó.

Các ID `[1m]` hiện có giữ nguyên chính sách rút gọn gốc của Claude. Hãy bắt đầu phiên mới để kiểm tra cửa sổ đã đổi.

## Thiếu một mô hình {#a-model-is-missing}

Hãy kiểm tra trình thực thi đã chọn, mức sẵn sàng của nó, đăng nhập gốc, việc gán nhà cung cấp, giao thức endpoint và danh sách mô hình đã lưu. Làm mới danh mục mô hình trên máy tính đó. Mô hình có mặt trên Local không tự động khả dụng trên trình thực thi từ xa. Dùng [mô hình cục bộ](/vi/local-models/) cho các bước kiểm tra riêng của Ollama.
