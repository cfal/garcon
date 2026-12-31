---
title: "Tệp và chỉnh sửa"
description: "Duyệt và sửa tệp trên trình thực thi đã chọn với lưu theo phiên bản, xử lý xung đột và bản nháp trình duyệt có thể khôi phục."
---

Chế độ xem Tệp duyệt hệ thống tệp của trình thực thi đã chọn bên trong ranh giới dự án đã cấu hình. Một tệp trên Local không phải tệp tải lên từ trình duyệt, và một đường dẫn từ xa không được phân giải trên bộ điều khiển.

## Duyệt và mở {#browse-and-open}

Mở **Tệp** từ menu thêm của không gian làm việc. Xác nhận trình thực thi và thư mục, duyệt cây thư mục và mở tệp trong trình soạn thảo. Chế độ xem văn bản, Markdown và hình ảnh dùng trình xem tương ứng; tùy chọn vị trí mở nằm trong **Cài đặt > Ứng dụng > Hành vi**.

Dùng tìm kiếm tệp và điều hướng trong trình soạn thảo cho các kho lớn hơn. Việc liệt kê thư mục và đọc tệp có giới hạn; một cây lớn hoặc tệp nhị phân không được bảo đảm tải như tài liệu văn bản không giới hạn. Việc nhắc tệp trong cuộc trò chuyện dùng cùng ngữ cảnh dự án gắn với trình thực thi đó.

Để hiển thị ảnh đã tạo trong cuộc trò chuyện, hãy yêu cầu tác nhân lưu một tệp PNG tối đa 4 MiB dưới tên `example.png` trong thư mục dự án của cuộc trò chuyện trên trình thực thi tương ứng. Yêu cầu tác nhân đưa đoạn Markdown sau vào câu trả lời.

```markdown
![Example](example.png)
```

Nếu ảnh nằm ngoài thư mục có thể truy cập, hãy yêu cầu lưu một bản sao trong dự án. Liên kết `sandbox:` cũng chịu giới hạn truy cập thư mục này.

## Chỉnh sửa an toàn {#edit-safely}

Lưu từ trình soạn thảo hoặc dùng Cmd/Ctrl+S khi khung xem tệp đang có tiêu điểm. Garcon dùng lưu theo phiên bản để phát hiện thay đổi đã xảy ra kể từ khi tệp được đọc. Nếu tác nhân hoặc công cụ khác đã đổi tệp, hãy so sánh nội dung hiện tại trước khi ghi đè lên.

Khi có thể, hãy giữ các lần chỉnh sửa đồng thời ở các tệp hoặc worktree riêng. Nhiều ô trình duyệt không cô lập được các lần ghi lên cùng một bản checkout. Một lần lưu thất bại phải để lại bản nháp của bạn để xem lại chứ không được coi là đã ghi thành công.

## Khôi phục và ranh giới {#recovery-and-boundaries}

Khôi phục bản nháp tệp trong trình duyệt chỉ là tính năng hỗ trợ, không phải bản sao lưu của kho. Hãy kiểm tra cảnh báo khôi phục trước khi đóng một tab. Sau lần lưu bị ngắt kết nối, hãy làm mới hoặc so sánh tệp thực tế trước khi thử lại; việc ghi có thể đã hoàn tất rồi.

Nếu không mở được thư mục, hãy kiểm tra trình thực thi đích, mức sẵn sàng, thư mục gốc dự án được phép, liên kết mềm và quyền của tài khoản. Khi đích từ xa đã chọn bị lỗi, Garcon không bao giờ chuyển sang truy cập tệp cục bộ trên bộ điều khiển. Nếu kênh điều khiển chính (primary) hoạt động nhưng nội dung tệp không tải được, hãy kiểm tra kết nối bulk của trình thực thi.

Dùng [Git](/vi/git/) để kiểm tra bản vá cuối cùng và [terminal](/vi/terminals/) cho các bài kiểm tra dự án. Ranh giới dự án đã cấu hình giới hạn dịch vụ tệp của Garcon; nó không phải cô lập tiến trình cho các lệnh tùy ý của tác nhân.
