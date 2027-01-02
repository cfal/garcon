---
title: "Lệnh do tác nhân viết"
description: "Hiểu các yêu cầu in-band của tác nhân trong Garcon về danh tính, tin nhắn, công việc được ủy quyền, lịch chạy và ticket lâu dài."
---

Hãy dùng [Garcon Script](/vi/garcon-script/) cho các yêu cầu mới của trợ lý. Chọn script tích hợp phù hợp qua **Thao tác khác > Đoạn mẫu tự động**, hoặc `All calls` để có hướng dẫn bám theo quy tắc hiện tại của cuộc trò chuyện. Các tích hợp hiện có vẫn có thể phát lệnh XML cũ. Lệnh bắt đầu bằng dấu gạch chéo trong ô soạn và CLI bên ngoài có điểm vào riêng.

## Vị trí đặt khối lệnh và điều khiển {#placement-and-controls}

Hãy yêu cầu trợ lý xuất một khối `<garcon-script>` hoàn chỉnh nằm trên các dòng riêng ngoài khối mã Markdown. Khối đó phải là thứ cuối cùng trong phản hồi của trợ lý, không có lệnh gọi công cụ nào sau nó. Một số nhà cung cấp nén đoạn văn bản viết trước lệnh gọi công cụ, và một khối nằm bên trong đoạn văn bản bị nén đó sẽ không bao giờ đến được Garcon. Giữ các yêu cầu cũ trong tin nhắn riêng biệt, cũng đặt ở cuối phản hồi của trợ lý và không có lệnh gọi công cụ phía sau. Các bản cập nhật tiến độ bị nén không bao giờ chạy lệnh. Lệnh cũ và thao tác Script dùng chung [Quy tắc Script](/vi/permissions/#script-rules) của trình thực thi. Cả `chat_id()` và `garcon-get-chat-id` đều hoạt động bất cứ khi nào Script được bật. Hãy kiểm tra những quy tắc đó trước khi gỡ lỗi một đoạn mẫu văn bản hoặc đoạn mẫu script cũ.

## Danh tính và tin nhắn {#identity-and-messages}

Dùng `chat_id()` để lấy danh tính hiện tại. Với một người nhận đã có, hãy dùng `send_message(recipients, body)`. Kiểm tra đích trước khi tiết lộ ngữ cảnh dự án. Cuộc trò chuyện con có thể dùng `reply_parent(body)` để liên hệ cuộc trò chuyện mẹ.

Tác nhân nhận đọc từng tin nhắn, câu trả lời hoặc lời nhắc tiếp tục trong một khối `<garcon-message>` riêng. Khối này chứa ID và tiêu đề đã lưu của cuộc trò chuyện gửi nếu có. Khi trả lời, dùng `hide_chat_id=True` để ẩn ID hoặc `hide_name=True` để ẩn tiêu đề trong nội dung tác nhân nhận được. Người dùng vẫn thấy ai đã trả lời.

## Công việc được ủy quyền {#delegated-work}

Hãy yêu cầu một đợt đánh giá có giới hạn với phạm vi và kết quả mong đợi rõ ràng. Khi có quyền, trợ lý có thể yêu cầu một cuộc trò chuyện con mới như sau.

```xml
<garcon-script>
child = start_child_chat(
    "Review the parser diff without editing files.",
    preambles=["task:report"],
    script_permissions={"reply_parent": "allow"},
)
return child["chat_id"]
</garcon-script>
```

Kiểm tra các cuộc trò chuyện con trực tiếp bằng `list_child_chats()` trước khi bắt đầu thêm một cuộc khác. Dùng `resume_child_chat(chat_id, prompt)` cho lượt tiếp theo và `stop_child_chat(chat_id)` để dừng công việc nhưng vẫn giữ cuộc trò chuyện. Sao chép lịch sử đòi hỏi thẩm quyền riêng và để tệp dự án nguyên vị trí.

Với cuộc trò chuyện không có mẹ, hãy dùng `start_chat(prompt)`. Tiếp tục cuộc trò chuyện đã có bằng `resume_chat(chat_id, prompt)` và kiểm tra trường `delivery` của nó. `permission_mode` truyền kèm một lần tiếp tục chỉ áp dụng cho một lượt. Nếu bạn chuyển tác nhân khi tiếp tục, Garcon lưu chế độ đó cho các lần sau. Một chat con trên executor khác không thể dùng `reply_parent` với phạm vi mặc định "Chỉ trình thực thi này".

Mỗi lần bắt đầu hoặc tiếp tục trả về biên nhận chấp nhận với `chat_id`, không phải hoàn tất. Hãy yêu cầu chat con gửi kết quả ngắn bằng `reply_parent`. Kiểm tra tiến độ bằng `chat_status` và `read_chat(chat_id, limit=3, text_limit=200)`: running nghĩa là vẫn đang làm việc; `last_turn` nghĩa là thất bại hoặc bị gián đoạn; idle không có trường này nghĩa là đã hoàn thành hoặc đang chờ. Hàng lỗi cho biết lý do nếu tác tử ghi lại. Dùng `read_chat` cho toàn bộ câu trả lời. Im lặng không chứng minh điều gì: sự cố hoặc giới hạn sử dụng không báo cho ai.

Để có hai đánh giá độc lập và một báo cáo tổng hợp, hãy [thu thập hai đánh giá độc lập](/vi/garcon-script/#collect-two-independent-reviews).

## Lịch chạy và ticket {#schedules-and-tickets}

Để tạo [prompt theo lịch](/vi/schedules/) qua Python, hãy dùng quy tắc `schedules` cho mọi thao tác ghi. Với [ticket](/vi/tickets/), hãy đọc bản ghi trước khi thực hiện thay đổi phụ thuộc phiên bản như nhận phụ trách.

## Kết quả và kết quả không rõ {#results-and-unknown-outcomes}

Việc được tiếp nhận không phải đã hoàn tất. Hãy đối chiếu kết quả với đúng cuộc trò chuyện con đã yêu cầu. Dùng `reply_parent` để nhận báo cáo của chat con và `read_chat` để xem câu trả lời hoặc lỗi mới nhất. Với `<garcon-start-agent>` hoặc `<garcon-resume-agent>` kiểu cũ không có `async="true"`, Garcon đợi tối đa một giờ cho lượt con rồi báo `result-unavailable` (`receipt-unavailable`). Đầu ra nhận được có thể không đầy đủ; việc xóa/tải lại cuộc trò chuyện mẹ hoặc khởi động lại bộ điều khiển có thể làm gián đoạn các lệnh gọi lại đang chờ mà không hoàn tác công việc của cuộc trò chuyện con.

Khi kết quả không rõ, hãy kiểm tra công việc hiện có trước khi đưa ra yêu cầu bắt đầu mới. Một yêu cầu mới có thể tạo cuộc trò chuyện con thứ hai. [CLI](/vi/cli/) cung cấp các mã định danh lượt chính xác khi tự động hóa cần theo dõi hoàn tất chính xác.
