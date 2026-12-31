---
title: "Tham chiếu cài đặt"
description: "Tìm các tùy chọn giao diện lưu trên trình duyệt và các cài đặt máy chủ cho nhà cung cấp, tự động hóa, thông báo, GitHub và trình thực thi."
---

Tùy chọn Ứng dụng áp dụng cho trình duyệt hiện tại. Hầu hết cài đặt Máy chủ được dùng chung giữa các máy khách, nhưng thông báo trình duyệt là riêng của từng trình duyệt. Dùng ô tìm kiếm để tìm một cài đặt theo nhãn của nó. Ô tìm kiếm cũng tìm thấy quy tắc Script, quyền quản trị trình thực thi và tên trình thực thi, rồi mở đúng điều khiển tương ứng.

## Ứng dụng {#app}

| Mục | Các điều khiển |
| --- | --- |
| Giao diện | Ngôn ngữ, chủ đề, kiểu chữ và cách trình bày không gian làm việc |
| Hành vi | Cho phép trò chuyện trực tiếp (tắt theo mặc định), âm báo hoàn thành tác vụ và khôi phục tệp |
| Phím tắt | Tổ hợp phím, tùy chọn gửi/định hướng của ô soạn tin nhắn và tham chiếu lệnh |

Garcon theo ngôn ngữ của trình duyệt và dùng tiếng Anh khi chưa có bản dịch cho ngôn ngữ đó. Để tự chọn ngôn ngữ, hãy dùng **Giao diện > Ngôn ngữ** hoặc menu trên trang đăng nhập. Trang sẽ tải lại và các tệp đính kèm chưa gửi sẽ bị mất. Câu trả lời của tác nhân, tên công cụ và chi tiết lỗi giữ nguyên ngôn ngữ gốc.

Việc đổi một tùy chọn Ứng dụng trên laptop của bạn không cấu hình cho điện thoại hay hồ sơ trình duyệt khác. Xóa dữ liệu trang web có thể xóa luôn những tùy chọn này cùng các bản nháp khôi phục cục bộ.

Dùng biểu tượng bánh răng trong trình sửa tệp, quy trình, lời dẫn hoặc lời nhắc đã lên lịch để đổi cỡ chữ và chế độ Vim cho tất cả trình sửa. Lời dẫn văn bản và lời nhắc đã lên lịch dùng chung cài đặt riêng cho ngắt dòng (mặc định bật) và số dòng (mặc định tắt). Lời dẫn Python dùng cài đặt mã.

## Máy chủ {#server}

| Mục | Các điều khiển |
| --- | --- |
| Nhà cung cấp | Đăng nhập Claude Code, Codex và Google Antigravity, hồ sơ tùy chỉnh, [proxy](/vi/providers/#provider-proxies), mô hình và việc gán trình thực thi |
| Xác thực | Đăng xuất, đổi tên đăng nhập hoặc mật khẩu |
| Tác nhân khác | Trạng thái và cấu hình theo từng trình thực thi cho các tích hợp gốc khác |
| Chung | Tìm trong bản ghi hội thoại, vị trí chèn cuộc trò chuyện đã ghim, mẫu ẩn lệnh Bash và tiêu đề ứng dụng |
| Tự động hóa | Tiêu đề tự động, rút gọn khi chuyển tác nhân, thông điệp commit, tinh chỉnh prompt và mẫu trò chuyện từ ticket |
| Thông báo | [Thông báo trình duyệt](/vi/notifications/#browser-notifications) cho trình duyệt này và thiết lập Telegram |
| GitHub | [Trạng thái GitHub CLI](/vi/pull-requests/#check-github-cli-status) trên từng trình thực thi |
| Trình thực thi | Kết nối máy tính, tình trạng khả dụng và [quy tắc Script và CLI](/vi/permissions/#script-rules) cho từng máy và cho trình thực thi mới |
| Trình duyệt | Quyền mặc định và quy tắc theo trang web cho quyền truy cập của tác nhân, tải lên và tải xuống trong các tab trình duyệt trên trình thực thi |

Chỉ dẫn mở đầu, Đoạn mẫu và Prompt theo lịch là các mục riêng trong menu Thao tác khác của thanh bên, không phải các tab Cài đặt bị ẩn.

## Vị trí chạy tạo nội dung {#generation-placement}

Các tùy chọn tạo một lần có thể chọn trình thực thi, tác nhân, nhà cung cấp, mô hình và mức suy luận. Tùy chọn Tự động (Local) chạy trên Local. Việc chọn rõ mô hình tạo nội dung từ xa không làm di chuyển thao tác kho mã nguồn bên dưới: thông điệp commit có thể được tạo trên máy B trong khi Git vẫn ở máy A.

Các lựa chọn trình thực thi/mô hình không khả dụng cần được sửa lại. Đừng mặc định rằng Garcon sẽ âm thầm gửi tác vụ sang nhà cung cấp khác. Việc tạo tiêu đề và tinh chỉnh prompt có thể gửi văn bản của prompt hoặc liên quan đến dự án đến mô hình đã cấu hình, kể cả lệnh Shell đầu tiên hoặc ghi chú đầu tiên khi bật tự động tạo tiêu đề.

## Thay đổi tài khoản {#account-changes}

Đổi tên đăng nhập hoặc mật khẩu yêu cầu mật khẩu hiện tại. Khi đổi thành công, tab trình duyệt đã gửi yêu cầu vẫn được giữ lại trong khi các token trình duyệt trước đó bị thu hồi; các thiết bị khác có thể phải đăng nhập lại. Đăng xuất chỉ ảnh hưởng đến phiên trình duyệt hiện tại và các tab dùng chung phiên đó, không ảnh hưởng đến mọi thiết bị hay các tiến trình đang chạy.

Hãy đọc phần [bảo mật](/vi/security/) trước khi mở bộ điều khiển ra truy cập từ xa hoặc bật các quyền CLI mạnh cho worker.
