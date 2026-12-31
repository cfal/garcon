---
title: "Đoạn mẫu và biến"
description: "Lưu prompt dùng lại được, mở rộng đối số và biến thời gian, và dùng cùng đoạn mẫu đó trong cuộc trò chuyện lẫn công việc theo lịch."
---

Đoạn mẫu chèn văn bản dùng lại được và có thể chỉnh sửa vào prompt. Chúng khác chỉ dẫn mở đầu: việc chèn thay đổi bản nháp mà bạn có thể kiểm tra, thay vì áp dụng chỉ dẫn ở ranh giới hội thoại.

## Lưu và chèn {#save-and-insert}

Mở **Đoạn mẫu** từ menu Thao tác khác. Chọn tên viết tắt, mẫu và đối số mặc định tùy chọn. Chèn bằng bảng chọn, tiền tố gọi nội dòng (mặc định `;;`), hoặc `/snippet <short-name> [arguments]` (`/s <short-name> [arguments]` là tên viết tắt). Tên viết tắt là bắt buộc. Các chỉ dẫn mở đầu có tên viết tắt cũng xuất hiện trong bảng chọn chung.

Trong cuộc trò chuyện, nhập `/s amp` hoặc chọn tập lệnh bằng `;;` để thêm vào bản nháp. Dùng nút đoạn mẫu để chọn nhiều tập lệnh mà không đóng danh sách. Đoạn mẫu và chỉ dẫn mở đầu dạng văn bản vẫn chèn văn bản có thể chỉnh sửa. Lời nhắc đã lên lịch và Shell không cho chọn tập lệnh.

Ví dụ, hãy lưu một mẫu xem lại:

```text
Review {{arguments}} in {{project_path}}.
Prioritize correctness, failure cases and missing tests.
Do not change files. Report findings with file references.
```

Cung cấp đối số qua bảng chọn và kiểm tra bản nháp đã mở rộng trước khi gửi. Việc chèn tự nó không khởi chạy tác nhân và không kiểm tra tính hợp lệ của lệnh shell.

## Biến trong mẫu {#template-variables}

| Biến | Ý nghĩa |
| --- | --- |
| `{{arguments}}` | Đối số được truyền vào hoặc đối số mặc định đã lưu |
| `{{project_path}}` | Đường dẫn dự án đích chuẩn xác |
| `{{chat_id}}` | Danh tính cuộc trò chuyện đích |
| `{{current_date}}` | Ngày UTC, `YYYY-MM-DD` |
| `{{current_date_local}}` | Ngày theo giờ bộ điều khiển, `YYYY-MM-DD` |

Khi chèn thông thường, ngày được phân giải ngay lập tức. Văn bản trông giống biến runtime bên trong giá trị đối số/đường dẫn vẫn giữ nguyên văn chứ không bị diễn giải đệ quy. `{{current_time}}` không được hỗ trợ.

## Prompt theo lịch {#scheduled-prompts}

Trình soạn prompt theo lịch hỗ trợ nút Chèn đoạn mẫu và tiền tố gọi nội dòng. Đối số và đường dẫn dự án đích được mở rộng lúc chèn; token ID cuộc trò chuyện và ngày vẫn giữ hoạt động cho đến từng lần gửi. Nội dung và tiêu đề cuộc trò chuyện tùy chỉnh dùng cùng một thời điểm gửi.

Garcon lưu nội dung có thể chỉnh sửa sau khi thay biến, không phải tham chiếu tự cập nhật đến đoạn mẫu. Sửa đoạn mẫu sau đó không ghi lại các lịch đã có. Để trì hoãn ngày đúng cách, hãy chèn qua trình soạn lịch thay vì mở rộng trước một bản nháp thông thường.

## Shell và Notes {#shell-and-notes}

Việc tự động diễn giải lệnh gạch chéo/đoạn mẫu bị tắt đối với đầu vào nguyên văn của Shell, nhưng thao tác chèn chủ động vẫn khả dụng để soạn nội dung. Hãy kiểm tra mọi lệnh đã chèn trước khi gửi. Hệ thống đoạn mẫu không phải cơ chế chèn dấu thoát hay kiểm tra an toàn cho shell.

Mẫu và đối số mỗi thứ bị giới hạn 32.000 ký tự; đoạn mẫu sau khi mở rộng bị giới hạn 64.000 ký tự. Hãy đổi tiền tố gọi nội dòng trong **Cài đặt > Ứng dụng > Hành vi** nếu nó xung đột với văn bản thông thường của bạn.
