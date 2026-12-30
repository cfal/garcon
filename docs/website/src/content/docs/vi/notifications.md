---
title: "Thông báo"
description: "Cấu hình thông báo trên trình duyệt, âm thanh và Telegram, hiểu các yêu cầu quyền và kiểm tra việc gửi thông báo khi cửa sổ Garcon không có tiêu điểm."
---

Thông báo giúp bạn để ý các lượt đã hoàn tất và những yêu cầu cần chú ý mà không phải theo dõi mọi cuộc trò chuyện. Chúng không thay thế việc kiểm tra bản ghi hội thoại được lưu giữ hoặc trạng thái hàng đợi hiện tại.

## Thông báo trên trình duyệt {#browser-notifications}

Trong từng trình duyệt, mở **Cài đặt > Máy chủ > Thông báo**, bật thông báo trên trình duyệt và cấp quyền cho trang web. Tùy chọn này mặc định tắt và áp dụng cho trình duyệt đó. Không có công tắc riêng cho từng cuộc trò chuyện. API Notification yêu cầu trình duyệt được hỗ trợ và ngữ cảnh bảo mật, thường là HTTPS hoặc localhost.

Khi cửa sổ Garcon không có tiêu điểm, ứng dụng gửi thông báo hoàn tất, phê duyệt và câu hỏi có cấu trúc cho các cuộc trò chuyện AI. Cuộc trò chuyện Shell và Notes được loại trừ. Thông báo quyền sẽ biến mất khi yêu cầu tương ứng không còn. Chính sách thông báo của trình duyệt và hệ điều hành vẫn có thể chặn việc gửi.

Nếu không thấy gì xuất hiện, hãy kiểm tra Garcon đã kết nối, chuyển sang ứng dụng khác và xác minh quyền của trang web cùng cài đặt Focus (Không làm phiền) của hệ điều hành.

## Telegram {#telegram}

1. Trong **Thông báo qua Telegram**, nhập token bot riêng và chọn **Lưu token**.
2. Mở liên kết thiết lập bằng tài khoản Telegram dự định và khởi động bot.
3. Chọn **Kiểm tra tin nhắn của người dùng** và xác minh tài khoản đã liên kết.
4. Chọn **Gửi thử** và xác nhận đã nhận được. Hãy xem lại nội dung nào rời khỏi không gian làm việc của bạn trước khi bật gửi cho các dự án nhạy cảm.

Telegram là dịch vụ bên ngoài. Việc bật nó tách biệt với việc chọn mô hình cục bộ và với cách mã hóa đường truyền trình thực thi.

## Tùy chọn âm thanh và giao diện {#sound-and-interface-preferences}

Chọn **Âm báo hoàn thành tác vụ** trong **Cài đặt > Ứng dụng > Hành vi**. Cài đặt chủ đề nằm trong **Ứng dụng > Giao diện**. Cả hai tùy chọn đều áp dụng cho trình duyệt hiện tại. Tab bị tắt tiếng hoặc chính sách tự động phát của trình duyệt có thể ảnh hưởng đến âm thanh ngay cả khi lượt đã hoàn tất thành công.

## Giới hạn vận hành {#operational-limits}

Garcon cố gắng gửi thông báo để nhắc bạn, nhưng không đảm bảo bạn sẽ nhận được. Thông báo không phải là biên nhận tác vụ được lưu lâu dài. Thông báo bị thiếu không chứng minh có lỗi, và thông báo đã gửi không chứng minh mã đúng. Hãy dùng cuộc trò chuyện hoặc kết quả theo đúng lượt của CLI để có trạng thái chính thức.
