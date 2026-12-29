---
title: "Các tích hợp tác nhân"
description: "Chọn giữa các tác nhân lập trình gốc, Trò chuyện trực tiếp và Shell, với cài đặt theo từng trình thực thi và điều khiển tùy theo khả năng của từng tích hợp."
---

Hãy chọn trình thực thi trước rồi mới chọn tác nhân. Máy tính đó phải có tệp thực thi của tác nhân, đăng nhập gốc và bộ công cụ dự án. Danh mục hiện tại của Garcon quyết định các mô hình, chế độ quyền, mức suy luận, tệp đính kèm và thao tác phiên khả dụng.

## Các lựa chọn tích hợp {#integration-choices}

| Tích hợp | Nơi thiết lập | Thực thi |
| --- | --- | --- |
| Claude Code | Cài đặt > Máy chủ > Nhà cung cấp | Phiên Claude gốc, với đăng nhập hoặc endpoint Anthropic Messages được hỗ trợ |
| Codex | Cài đặt > Máy chủ > Nhà cung cấp | Phiên Codex gốc, với đăng nhập hoặc endpoint Responses được hỗ trợ |
| Google Antigravity | Cài đặt > Máy chủ > Nhà cung cấp | Antigravity CLI và đăng nhập Google hoặc khóa API Gemini |
| Cursor Agent | Cài đặt > Máy chủ > Tác nhân khác | Cursor CLI và thông tin xác thực riêng trên trình thực thi |
| OpenCode | Cài đặt > Máy chủ > Tác nhân khác | Cấu hình và nhà cung cấp OpenCode riêng trên trình thực thi |
| Amp | Cài đặt > Máy chủ > Tác nhân khác | Amp CLI và đăng nhập riêng trên trình thực thi |
| Factory Droid | Cài đặt > Máy chủ > Tác nhân khác | Factory CLI và đăng nhập riêng trên trình thực thi |
| Vercel fx | Cài đặt > Máy chủ > Tác nhân khác | fx CLI, đăng nhập và cấu hình mô hình riêng trên trình thực thi |
| Pi | Cài đặt > Máy chủ > Tác nhân khác | Pi CLI và cấu hình riêng trên trình thực thi |
| Trò chuyện trực tiếp | Cài đặt > Ứng dụng > Hành vi > Cho phép trò chuyện trực tiếp (tắt theo mặc định), rồi Máy chủ > Nhà cung cấp | Cuộc trò chuyện với mô hình trực tiếp mà không có phiên công cụ tác nhân lập trình gốc |
| Shell | Chọn Shell khi tạo cuộc trò chuyện | Lệnh shell trên trình thực thi hoặc Notes; lệnh không cần thông tin xác thực mô hình |

Container chính thức bao gồm các CLI gốc. Với bản đóng gói dựng sẵn và bản build từ mã nguồn, hãy cài các CLI bạn cần trên từng trình thực thi và kiểm tra `PATH` của tài khoản dịch vụ. **Tác nhân khác** hiển thị trạng thái và lệnh đăng nhập của từng tích hợp, chứ không phải công tắc bật. Với tác nhân không có thao tác đăng nhập được quản lý, hãy đăng nhập từ terminal trên trình thực thi dưới cùng tài khoản hệ điều hành chạy Garcon.

## Claude Code {#claude-code}

Dùng Claude Code 2.1.238 trở lên. `CLAUDE_BINARY` ghi đè việc tìm tệp thực thi. Mục Nhà cung cấp hiện trạng thái xác thực gốc và điều khiển đăng nhập. Endpoint tùy chỉnh phải dùng giao thức Anthropic Messages tương thích; endpoint Chat Completions không thể dùng thay cho endpoint Anthropic Messages.

Hậu tố cửa sổ ngữ cảnh như `[200k]` phụ thuộc vào phiên bản và mô hình Claude được cấu hình. Hãy dùng danh mục hiện tại thay vì tự đoán hậu tố. Xem [Nhà cung cấp và mô hình](/vi/providers/#claude-context-windows).

Trên các mô hình Claude hiện nay, một bản cập nhật tiến độ đến dưới dạng khối suy luận (thinking). Garcon coi nó là bản cập nhật tiến độ chỉ khi cả năm điều kiện sau cùng đúng trên một phản hồi: kiểu hiển thị suy luận là `updates`, ID yêu cầu bắt đầu bằng `req_`, tên mô hình bắt đầu bằng `claude-`, khối có chữ ký không trống, và khối có văn bản không trống. Suy luận từ các nhà cung cấp khác vẫn là suy luận trừ khi một gateway bắt chước cả năm điều kiện. Amazon Bedrock và các gateway làm mất ID yêu cầu không bị ảnh hưởng: các khối suy luận của chúng vẫn là suy luận. Một gateway viết lại yêu cầu để xin bản tóm tắt suy luận có thể khiến những bản tóm tắt đó xuất hiện như bản cập nhật tiến độ.

## Codex {#codex}

Dùng Codex 0.180.0 trở lên. Kết nối Codex trong mục Nhà cung cấp trên trình thực thi dự định. `GARCON_CODEX_CLI` ghi đè tệp thực thi gốc. Nhà cung cấp tùy chỉnh yêu cầu endpoint tương thích Responses. Hãy tìm giá trị suy luận và quyền từ danh mục; không phải mô hình nào cũng chấp nhận mọi mức suy luận.

Hãy dừng lượt Codex đang chạy với quyền truy cập đầy đủ trước khi chọn chế độ quyền chặt hơn.

Codex cung cấp rút gọn gốc qua Garcon. Lần tải lại phiên gốc đọc phiên đã lưu của tác nhân đó; nó không lấy đăng nhập hay tệp của máy tính khác.

## Google Antigravity {#google-antigravity}

Cài Antigravity CLI (`agy`) trên trình thực thi. Đăng nhập qua mục Nhà cung cấp hoặc đặt `GEMINI_API_KEY` trên máy đó. Dùng `GARCON_ANTIGRAVITY_BINARY` nếu tệp thực thi nằm ngoài đường dẫn tìm kiếm của tài khoản dịch vụ. `GARCON_ANTIGRAVITY_AUTH_METHOD` mặc định là `gemini-api-key` khi có khóa và là `oauth-personal` trong các trường hợp còn lại. Xem [cấu hình](/vi/configuration/#native-executables-and-environment) cho các phương thức đăng nhập khác.

## Cursor Agent {#cursor-agent}

Cài Cursor Agent và đăng nhập vào CLI của nó trên trình thực thi. `GARCON_CURSOR_BINARY` ghi đè việc tìm tệp thực thi; `CURSOR_API_KEY` có thể cung cấp khóa API gốc. Đăng nhập trình duyệt trên bộ điều khiển không cấu hình môi trường CLI từ xa.

## OpenCode {#opencode}

Cài OpenCode và cấu hình nhà cung cấp của nó trên máy thực thi. Cấu hình và cơ sở dữ liệu phiên gốc của nó vẫn nằm riêng trên trình thực thi. OpenCode cung cấp rút gọn gốc. Hãy dừng lượt đang chạy ở chế độ Bỏ qua kiểm tra quyền hoặc Chấp nhận chỉnh sửa trước khi chọn chế độ quyền chặt hơn. Trong Docker, hãy giữ các volume dữ liệu và trạng thái XDG của nó thay vì mặc định rằng thư mục cấu hình trên máy chủ đã được mount.

## Amp {#amp}

Cài Amp và xác thực CLI của nó trên trình thực thi. `AMP_BINARY` chọn một tệp thực thi khác. Tích hợp hiện tại có chế độ bỏ qua kiểm tra quyền; đừng suy ra rằng Garcon thêm các điều khiển lập kế hoạch, phê duyệt hay endpoint giống như những tích hợp khác cung cấp.

## Factory Droid {#factory-droid}

Cài Factory Droid và xác thực CLI gốc của nó trên trình thực thi. `FACTORY_BINARY` ghi đè tệp thực thi của nó. Giữ thông tin xác thực và lịch sử gốc của nó cùng tài khoản thực thi, kể cả các volume worker độc lập trong Docker.

## Vercel fx {#vercel-fx}

Cài [Vercel fx v0.0.20](https://github.com/vercel-labs/fx/releases/tag/v0.0.20) và chạy `fx login` hoặc cấu hình kết nối mô hình trên trình thực thi đã chọn. Đặt `GARCON_FX_BINARY` nếu chương trình khác dùng cùng tên. Container chính thức bao gồm fx.

Cuộc trò chuyện nhận văn bản và chạy ở chế độ `ask` của fx. Bạn có thể phê duyệt công cụ, định hướng lượt đang chạy, dừng nó và tiếp tục phiên. **Tải lại từ lịch sử gốc** yêu cầu v0.0.20 và quyền truy cập độc quyền vào phiên. Bản fork dùng bản ghi hội thoại Garcon và để phiên gốc nguyên vị trí. Hãy chọn tác nhân khác cho các tác vụ chạy một lần trong Tự động hóa.

## Pi {#pi}

Cài Pi và cấu hình thông tin xác thực trong CLI gốc của nó trên trình thực thi. `GARCON_PI_BINARY` hoặc `PI_BINARY` chọn tệp thực thi của nó. `PI_CODING_AGENT_DIR` đổi thư mục dữ liệu mặc định `~/.pi/agent`. `PI_CODING_AGENT_SESSION_DIR` chỉ ghi đè thư mục phiên. Hãy giữ vị trí đó nếu cần lịch sử gốc sau khi thay thế hoặc di chuyển.

Pi không có bước phê duyệt, nên công cụ của nó chạy với quyền của tài khoản chạy trình thực thi ở mọi chế độ quyền.

## Trò chuyện trực tiếp và Shell {#direct-chat-and-shell}

Trò chuyện trực tiếp dùng endpoint OpenAI Responses, OpenAI Chat Completions hoặc Anthropic Messages đã cấu hình cho hội thoại. Nó không phải tác nhân gốc đang chạy công cụ dự án. [Mô hình cục bộ](/vi/local-models/) dùng các endpoint tương thích thông qua trình thực thi đã chọn.

[Shell và Notes](/vi/shell/) cung cấp các lượt lệnh được ghi lại và ghi chú mà không có phiên tác nhân lập trình. Tính năng tìm Shell khả dụng trên Linux và macOS, không khả dụng trên trình thực thi Windows. Việc tự động tạo tiêu đề bằng AI là một cài đặt riêng và vẫn có thể gọi mô hình.

## Kiểm tra một tích hợp {#verify-an-integration}

Chọn máy tính và tác nhân, xác nhận một mô hình xuất hiện, rồi gửi một tác vụ chỉ đọc trong một dự án đã biết. Nếu thất bại, hãy kiểm tra tệp thực thi, đăng nhập, gán endpoint và công cụ dự án từ terminal của máy tính đó. Đăng nhập CLI thành công trên Local không chứng minh cùng tích hợp đó hoạt động từ xa.
